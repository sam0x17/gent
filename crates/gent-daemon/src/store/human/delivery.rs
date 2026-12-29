//! Reconcile owner submissions with ordinary Gent mail. A replicated Inbox
//! post alone proves neither admission at the receiving node nor a chat ACK.
use super::*;

const BATCH: usize = 24;
// Transport already retries its unconfirmed packets. Limit additional repair
// to three durable event IDs per missing message, even across restarts.
const RETRY_AFTER: [i64; 3] = [60, 300, 1800];

#[derive(Clone, Copy, Default)]
pub(in crate::store) struct DeliveryScan {
    next: i64,
    before: Option<(i64, i64)>,
}

// Use the existing replicated marker format in a separate namespace. An
// older peer can forward this marker without treating it as a message ACK.
fn arrival_id(id: &str, chat: &str) -> String {
    gent_crypto::scoped_id(
        b"gent/inbox-arrival/v1\0",
        &[id.as_bytes(), chat.as_bytes()],
    )
    .to_string()
}

impl StoreSession<'_> {
    pub(super) fn inbox_arrived(&self, id: &str, chat: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT 1 FROM human_items h JOIN agents a ON a.node_id=h.origin
             WHERE h.k=?1 AND a.id=?2 AND h.receipt IS NULL",
            )?
            .exists(params![format!("received/{}", arrival_id(id, chat)), chat])?)
    }

    // Called from maintenance after current membership has been verified.
    // Page newest first. Only an endpoint with the actual matching native
    // message can repair it. Other replicas never originate another send.
    pub(in crate::store) fn repair_inbox_delivery(&self, scan: &mut DeliveryScan) -> Result<bool> {
        let local = self.identity.node.id();
        if self.timestamp < scan.next || !self.can_replicate(local) {
            return Ok(false);
        }
        let (at, seq) = scan.before.unwrap_or((i64::MAX, i64::MAX));
        let rows = self
            .db
            .prepare_cached(
                "SELECT json_extract(h.doc,'$.at'),h.seq,m.id,m.request_id,s.node_id,r.node_id
             FROM human_items h JOIN messages m ON m.id=substr(h.k,3)
             JOIN agents s ON s.id=m.sender AND s.provider='gent-inbox' AND s.revoked=0
             JOIN agents r ON r.id=m.recipient AND r.revoked=0
             WHERE h.k GLOB 'm/*' AND json_extract(h.doc,'$.user')=1
             AND h.deleted=0 AND (json_extract(h.doc,'$.at'),h.seq)<(?1,?2)
             AND json_extract(h.doc,'$.at')>?3
             AND json_extract(h.doc,'$.chat')=m.recipient AND h.origin=s.node_id
             AND (s.node_id=?4 OR r.node_id=?4)
             AND NOT EXISTS(SELECT 1 FROM human_items a WHERE a.k='received/'||m.id)
             AND NOT EXISTS(SELECT 1 FROM network_rejections n WHERE n.message=m.id)
             ORDER BY json_extract(h.doc,'$.at') DESC,h.seq DESC LIMIT ?5",
            )?
            .query_map(
                params![at, seq, self.timestamp - EXCHANGE_TTL_SECONDS, local, BATCH],
                |r| {
                    Ok((
                        (r.get::<_, i64>(0)?, r.get::<_, i64>(1)?),
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        scan.before = (rows.len() == BATCH).then(|| rows[BATCH - 1].0);
        scan.next = self.timestamp + if scan.before.is_some() { 2 } else { 15 };
        let mut changed = false;
        let mut queued = false;
        for (_, id, request, source, target) in rows {
            let m = self.message(&id)?;
            if !self.deliverable(&m)? {
                continue;
            }
            if m.acknowledged {
                // A receipt can predate Inbox replication or miss its
                // projection during temporary storage pressure.
                changed |= self
                    .replica_result(self.human_put(Doc::Received { id, receipt: None }))?
                    .is_some();
            } else if !self.inbox_arrived(&m.id, &m.recipient)? {
                if target == local {
                    changed |= self
                        .replica_result(self.human_put(Doc::Received {
                            id: arrival_id(&id, &m.recipient),
                            receipt: None,
                        }))?
                        .is_some();
                } else if source == local && self.inbox_link_allowed(&target) {
                    queued |= self.retry_inbox_event(&target, &request, &m)?;
                }
            }
        }
        if changed {
            self.sync_human()?;
        }
        Ok(changed || queued)
    }

    fn retry_inbox_event(&self, peer: &str, request: &str, m: &Message) -> Result<bool> {
        let age = self.timestamp.saturating_sub(m.created_at);
        let Some(slot) = RETRY_AFTER.iter().rposition(|delay| age >= *delay) else {
            return Ok(false);
        };
        let original = network::message_event_id(peer, &m.id);
        let event = gent_crypto::scoped_id(
            b"gent/inbox-repair/v1\0",
            &[original.as_bytes(), &[slot as u8]],
        );
        // The original event fixes the destination. Never redirect through
        // a moved chat, compete with an existing packet, or mint a new
        // request, grant, user message or wake claim.
        if !self
            .db
            .prepare_cached(
                "SELECT 1 FROM network_sent WHERE id=?1
             AND NOT EXISTS (SELECT 1 FROM network_sent WHERE id=?2)
             AND NOT EXISTS (SELECT 1 FROM network_events WHERE subject=?3)",
            )?
            .exists(params![original.to_string(), event.to_string(), m.id])?
            || !self.recent_round_trip(peer)?
        {
            return Ok(false);
        }
        self.db.execute_batch("SAVEPOINT inbox_retry")?;
        // A full queue, unavailable attachment or changing link must not
        // hold up presence or other messages. Recheck on the next pass.
        if self.queue_message_event(peer, event, request, m).is_err() {
            self.db
                .execute_batch("ROLLBACK TO inbox_retry; RELEASE inbox_retry")?;
            return Ok(false);
        }
        self.db.execute_batch("RELEASE inbox_retry")?;
        Ok(true)
    }
}
