//! One account inbox, replicated within the enrolled administration mesh.
//! Only negotiated native peers receive these records, never the web checkpoint.
//! Durable per-link cursors advance in the transaction queuing the encrypted
//! stream. Rotating the link (including recovery) replays the current records.
use super::{placement::rank, *};
use crate::messages::{
    Event,
    wire::{
        ENTRY_PROMPT_CAPABILITY, INBOX_CAPABILITY, INBOX_DELETE_CAPABILITY,
        INBOX_HANDLING_CAPABILITY, INBOX_REACTION_CAPABILITY, INBOX_TAG_LIFETIME_CAPABILITY,
        INBOX_TAGS_CAPABILITY, INBOX_UNREAD_CAPABILITY, OWNER_PROFILE_CAPABILITY,
        PRIVATE_PIPE_CAPABILITY, SECRET_ENTRY_CAPABILITY, SECRET_RECEIPT_CAPABILITY,
    },
};

const MAX_BATCH: usize = 256 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    scope: String,
    availability: config::Availability,
    records: Vec<(i64, String, Doc)>,
}
impl StoreSession<'_> {
    pub(super) fn human_scope(&self) -> String {
        self.config
            .service
            .as_ref()
            .map_or_else(|| self.config.cluster.id.clone(), |s| s.account_id.clone())
    }
    pub(in crate::store) fn inbox_link_allowed(&self, peer: &str) -> bool {
        self.can_replicate(peer) && self.can_replicate(self.identity.node.id())
    }
    pub(super) fn sync_human(&self) -> Result<()> {
        for (peer, _) in self.inbox_peers()? {
            if self.wire_version(&peer)? >= INBOX_CAPABILITY {
                self.human_sync_peer(&peer)?;
            } else {
                self.db
                    .execute("INSERT OR IGNORE INTO presence_requests VALUES(?1)", [peer])?;
            }
        }
        Ok(())
    }
    pub(in crate::store) fn human_sync_peer(&self, peer: &str) -> Result<()> {
        if !self.inbox_link_allowed(peer) {
            return Ok(());
        }
        let availability = self.config.availability()?.effective();
        // Keep the existing 0/1 projections readable by V17 and V18.
        let version = self.wire_version(peer)?;
        let projection = match version {
            PRIVATE_PIPE_CAPABILITY.. => 8u8,
            SECRET_RECEIPT_CAPABILITY.. => 7u8,
            INBOX_UNREAD_CAPABILITY.. => 6u8,
            ENTRY_PROMPT_CAPABILITY.. => 5u8,
            SECRET_ENTRY_CAPABILITY.. => 4u8,
            INBOX_DELETE_CAPABILITY.. => 3u8,
            INBOX_TAG_LIFETIME_CAPABILITY.. => 2u8,
            INBOX_TAGS_CAPABILITY.. => 1,
            _ => 0,
        };
        let (link, mut cursor, advertised, previous): (Vec<u8>, i64, Option<u8>, Option<u8>) = self.db.query_row(
            "SELECT l.outgoing,coalesce(h.cursor,0),a.availability,a.styled FROM network_links l
             LEFT JOIN human_peers h ON h.peer=l.peer AND l.outgoing=h.link
             LEFT JOIN human_advertised a ON a.peer=l.peer AND l.outgoing=a.link
             WHERE l.peer=?1",
            [peer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        if version >= INBOX_HANDLING_CAPABILITY {
            self.sync_marks(markers::HANDLING, peer, &link)?;
        }
        if version >= INBOX_REACTION_CAPABILITY {
            self.sync_marks(markers::REACTIONS, peer, &link)?;
        }
        if version >= OWNER_PROFILE_CAPABILITY {
            self.sync_owner_profile(peer, &link)?;
        }
        // A peer gaining signed prompts needs any cards from before its
        // cursor, just as a peer gaining deletion support needs tombstones.
        if let Some(old) = previous.filter(|&level| level < projection)
            && (old < 2
                || (old == 2
                    && self
                        .db
                        .prepare_cached("SELECT 1 FROM human_items WHERE deleted=1")?
                        .exists([])?)
                || (old < 6
                    && projection >= 6
                    && self
                        .db
                        .prepare_cached("SELECT 1 FROM human_items WHERE unread=1")?
                        .exists([])?)
                || (old < 5
                    && projection >= 4
                    && self
                        .db
                        .prepare_cached(
                            "SELECT 1 FROM human_items WHERE card IS NOT NULL AND
                            (?1<4 OR json_extract(doc,'$.fingerprint') GLOB 'secret:inline:*')",
                        )?
                        .exists([old])?))
        {
            cursor = 0;
        }
        // Older links skip proofs. On upgrade resume at the first missed
        // proof rather than replaying unrelated history from the beginning.
        if projection >= 7 && previous.is_some_and(|old| old < 7) && cursor > 0 {
            cursor = self.db.query_row(
                "SELECT coalesce(min(seq)-1,?1) FROM human_items WHERE receipt IS NOT NULL AND seq<=?1",
                [cursor], |r| r.get(0),
            )?;
        }
        if projection >= 8 && previous.is_some_and(|old| old < 8) && cursor > 0 {
            cursor = self.db.query_row(
                "SELECT coalesce(min(seq)-1,?1) FROM human_items WHERE card IS NOT NULL AND seq<=?1 AND json_extract(doc,'$.fingerprint') GLOB 'secret:pipe:*'",
                [cursor], |r| r.get(0),
            )?;
        }
        let mut records = Vec::new();
        let mut bytes = 0;
        // An old UI would offer an ordinary text reply on a private request.
        // Keep these rows local until that peer can handle the signed card.
        let source = match projection {
            7.. => "human_receipts",
            6 => "human_flags",
            4.. => "human_cards",
            3 => "human_latest",
            2 => "human_current",
            1 => "human_records",
            _ => "human_items",
        };
        let filter = match projection {
            5.. => "",
            // Keep the complete signed prompt together. Older clients can
            // still display ordinary prompts and completed masked receipts.
            4 => {
                "AND (json_extract(m.doc,'$.card') IS NULL OR json_extract(m.doc,'$.fingerprint') NOT GLOB 'secret:inline:*')"
            }
            _ => {
                "AND NOT EXISTS(SELECT 1 FROM human_items p WHERE p.seq=m.seq AND p.card IS NOT NULL)"
            }
        };
        // Omit reversals on legacy links. Replay them once the peer upgrades.
        let flags = if projection >= 6 {
            ""
        } else {
            "AND NOT EXISTS(SELECT 1 FROM human_items p WHERE p.seq=m.seq AND p.unread=1)"
        };
        let receipts = if projection >= 7 {
            ""
        } else {
            "AND NOT EXISTS(SELECT 1 FROM human_items p WHERE p.seq=m.seq AND p.receipt IS NOT NULL)"
        };
        let pipes = if projection >= 8 {
            ""
        } else {
            "AND NOT EXISTS(SELECT 1 FROM human_items p WHERE p.seq=m.seq AND p.card IS NOT NULL AND json_extract(p.doc,'$.fingerprint') GLOB 'secret:pipe:*')"
        };
        let mut q = self.db.prepare_cached(&format!(
            "SELECT seq,clock,origin,doc FROM {source} m WHERE seq>?1 {filter} {flags} {receipts} {pipes} ORDER BY seq LIMIT 65"
        ))?;
        let mut rows = q.query([cursor])?;
        while let Some(r) = rows.next()? {
            let doc: String = r.get(3)?;
            if records.len() == 64 || bytes + doc.len() > MAX_BATCH {
                self.db
                    .execute("INSERT OR IGNORE INTO presence_requests VALUES(?1)", [peer])?;
                break;
            }
            cursor = r.get(0)?;
            bytes += doc.len();
            records.push((r.get(1)?, r.get(2)?, serde_json::from_str(&doc)?));
        }
        // An empty batch is understood by every Inbox-capable peer. Send
        // it once per link or preference change, even before the first tag
        // edit or post. It never creates an Inbox item or a notification.
        if records.is_empty()
            && advertised == Some(rank(availability))
            && previous == Some(projection)
        {
            return Ok(());
        }
        let away = records.iter().find_map(|(_, _, d)| match d {
            Doc::CatchAll { enabled } => Some(*enabled),
            _ => None,
        });
        let batch = serde_json::to_value(Batch {
            scope: self.human_scope(),
            availability,
            records,
        })?;
        if !self.queue_human_batch(peer, batch, away)? {
            return Ok(());
        }
        self.db.execute("INSERT INTO human_peers(peer,link,cursor) VALUES(?1,?2,?3) ON CONFLICT(peer) DO UPDATE SET link=excluded.link,cursor=excluded.cursor",params![peer,link,cursor])?;
        self.db.execute(
            "INSERT INTO human_advertised(peer,link,availability,styled) VALUES(?1,?2,?3,?4)
             ON CONFLICT(peer) DO UPDATE SET link=excluded.link,availability=excluded.availability,styled=excluded.styled",
            params![peer, link, rank(availability), projection],
        )?;
        Ok(())
    }

    pub(super) fn queue_human_batch(
        &self,
        peer: &str,
        batch: Value,
        away: Option<bool>,
    ) -> Result<bool> {
        let event = Uuid::new_v4();
        self.db.execute_batch("SAVEPOINT inbox_batch")?;
        if let Err(e) = self.queue(peer, event, Event::HumanInbox { batch }, None) {
            self.db
                .execute_batch("ROLLBACK TO inbox_batch; RELEASE inbox_batch")?;
            if !e.is::<network::retention::QueueFull>() {
                return Err(e);
            }
            self.db
                .execute("INSERT OR IGNORE INTO presence_requests VALUES(?1)", [peer])?;
            return Ok(false);
        }
        self.db.execute(
            "INSERT INTO human_outbox VALUES(?1,?2)",
            params![event.to_string(), away],
        )?;
        self.db.execute_batch("RELEASE inbox_batch")?;
        Ok(true)
    }

    pub(in crate::store) fn receive_human(&self, peer: &str, value: Value) -> Result<()> {
        if !self.inbox_link_allowed(peer) {
            return Ok(());
        }
        if value.get("reactions").is_some() {
            return self.receive_reactions(value);
        }
        if value.get("handling").is_some() {
            return self.receive_handling(value);
        }
        if value.get("owner_profile").is_some() {
            return self.receive_owner_profile(value);
        }
        if value.get("secret_view").is_some() {
            return self.receive_secret_view(peer, value);
        }
        if value.get("secret_response").is_some() {
            return self.receive_secret_response(peer, value);
        }
        let Ok(batch) = serde_json::from_value::<Batch>(value) else {
            return Ok(());
        };
        if batch.scope != self.human_scope() || batch.records.len() > 64 {
            return Ok(());
        }
        if !self.recent_round_trip(peer)? {
            self.request_presence(peer)?;
        }
        let mut changed = false;
        for (clock, origin, doc) in batch.records {
            if !(1..=MAX_REGISTRATION_GENERATION as i64).contains(&clock)
                || id(&origin).is_err()
                || matches!(&doc, Doc::Entry(e) if e.card.is_some() && self.verify_card(e).is_err())
                || matches!(&doc, Doc::Received { id, receipt: Some(proof) } if proof.collector != origin || proof.verify(id, &self.state).is_err())
                || doc.key().is_err()
                || serde_json::to_vec(&doc)?.len() > MAX_RECORD
            {
                continue;
            }
            changed |= self
                .replica_result(self.merge_item(doc, clock, &origin))?
                .unwrap_or(false);
        }
        self.db.execute("INSERT INTO human_peers(peer,link,cursor,availability,seen) SELECT peer,outgoing,0,?2,?3 FROM network_links WHERE peer=?1 ON CONFLICT(peer) DO UPDATE SET cursor=CASE WHEN link=excluded.link THEN cursor ELSE 0 END,link=excluded.link,availability=excluded.availability, seen=excluded.seen",params![peer,rank(batch.availability),self.timestamp])?;
        if changed {
            self.publish_held()?;
            self.sync_human()?;
        }
        Ok(())
    }
}
