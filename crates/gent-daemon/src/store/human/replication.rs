//! One account inbox, replicated within the enrolled administration mesh.
//! Only negotiated native peers receive these records, never the web checkpoint.
//! Durable per-link cursors advance in the transaction queuing the encrypted
//! stream. Rotating the link (including recovery) replays the current records.
use super::*;
use crate::messages::{Event, wire::INBOX_CAPABILITY};

const MAX_BATCH: usize = 256 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    scope: String,
    availability: config::Availability,
    records: Vec<(i64, String, Doc)>,
}
fn rank(availability: config::Availability) -> u8 {
    match availability {
        config::Availability::Always => 0,
        config::Availability::Auto => 1,
        config::Availability::Occasional => 2,
    }
}
impl StoreSession<'_> {
    pub(super) fn human_scope(&self) -> String {
        self.config
            .service
            .as_ref()
            .map_or_else(|| self.config.cluster.id.clone(), |s| s.account_id.clone())
    }
    fn can_replicate(&self, node: &str) -> bool {
        self.state
            .state()
            .nodes
            .get(node)
            .is_some_and(|m| m.hosted_by.is_none())
            && self.authorize_registration_admin(node).is_ok()
    }
    pub(in crate::store) fn inbox_link_allowed(&self, peer: &str) -> bool {
        self.can_replicate(peer) && self.can_replicate(self.identity.node.id())
    }
    pub(super) fn human_hosts(&self) -> Result<Value> {
        let mut hosts = vec![(
            rank(self.config.availability()?.effective()),
            self.identity.node.id().to_owned(),
        )];
        let mut q = self
            .db
            .prepare("SELECT peer,availability FROM human_peers WHERE availability IS NOT NULL")?;
        for r in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u8>(1)?)))? {
            let (peer, priority) = r?;
            if self.can_replicate(&peer) && self.wire_version(&peer)? >= INBOX_CAPABILITY {
                hosts.push((priority, peer));
            }
        }
        hosts.sort();
        Ok(serde_json::to_value(hosts.into_iter().map(|(p,node)|json!({"node":node,"name":self.state.state().nodes[&node].name,"availability":(["always","auto","occasional"][p as usize])})).collect::<Vec<_>>())?)
    }
    pub(super) fn sync_human(&self) -> Result<()> {
        let peers=self.db.prepare("SELECT l.peer FROM network_links l LEFT JOIN human_peers h ON h.peer=l.peer ORDER BY coalesce(h.availability,1),l.peer")?.query_map([],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for peer in peers {
            if !self.can_replicate(&peer) {
                continue;
            }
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
        if !self
            .db
            .prepare_cached("SELECT 1 FROM human_items LIMIT 1")?
            .exists([])?
            || !self.can_replicate(peer)
            || !self.can_replicate(self.identity.node.id())
        {
            return Ok(());
        }
        let (link,mut cursor):(Vec<u8>,i64)=self.db.query_row("SELECT l.outgoing,coalesce(h.cursor,0) FROM network_links l LEFT JOIN human_peers h ON h.peer=l.peer AND l.outgoing=h.link WHERE l.peer=?1",[peer],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let mut records = Vec::new();
        let mut bytes = 0;
        let mut q = self.db.prepare(
            "SELECT seq,clock,origin,doc FROM human_items WHERE seq>?1 ORDER BY seq LIMIT 65",
        )?;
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
        if records.is_empty() {
            return Ok(());
        }
        let away = records.iter().find_map(|(_, _, d)| match d {
            Doc::CatchAll { enabled } => Some(*enabled),
            _ => None,
        });
        let event = Uuid::new_v4();
        let batch = serde_json::to_value(Batch {
            scope: self.human_scope(),
            availability: self.config.availability()?.effective(),
            records,
        })?;
        self.db.execute_batch("SAVEPOINT inbox_batch")?;
        if let Err(e) = self.queue(peer, event, Event::HumanInbox { batch }, None) {
            self.db
                .execute_batch("ROLLBACK TO inbox_batch; RELEASE inbox_batch")?;
            if !e.is::<network::retention::QueueFull>() {
                return Err(e);
            }
            self.db
                .execute("INSERT OR IGNORE INTO presence_requests VALUES(?1)", [peer])?;
            return Ok(());
        }
        self.db.execute(
            "INSERT INTO human_outbox VALUES(?1,?2)",
            params![event.to_string(), away],
        )?;
        self.db.execute("INSERT INTO human_peers(peer,link,cursor) VALUES(?1,?2,?3) ON CONFLICT(peer) DO UPDATE SET link=excluded.link,cursor=excluded.cursor",params![peer,link,cursor])?;
        self.db.execute_batch("RELEASE inbox_batch")?;
        Ok(())
    }

    pub(in crate::store) fn receive_human(&self, peer: &str, value: Value) -> Result<()> {
        if !self.can_replicate(peer) || !self.can_replicate(self.identity.node.id()) {
            return Ok(());
        }
        let Ok(batch) = serde_json::from_value::<Batch>(value) else {
            return Ok(());
        };
        if batch.scope != self.human_scope() || batch.records.len() > 64 {
            return Ok(());
        }
        let mut changed = false;
        for (clock, origin, doc) in batch.records {
            if !(1..=MAX_REGISTRATION_GENERATION as i64).contains(&clock)
                || id(&origin).is_err()
                || doc.key().is_err()
                || serde_json::to_vec(&doc)?.len() > MAX_RECORD
            {
                continue;
            }
            changed |= self
                .replica_result(self.merge_item(doc, clock, &origin))?
                .unwrap_or(false);
        }
        self.db.execute("INSERT INTO human_peers(peer,link,cursor,availability,seen) SELECT peer,outgoing,0,?2,?3 FROM network_links WHERE peer=?1 ON CONFLICT(peer) DO UPDATE SET availability=excluded.availability, seen=excluded.seen",params![peer,rank(batch.availability),self.timestamp])?;
        if changed {
            self.publish_held()?;
            self.sync_human()?;
        }
        Ok(())
    }
}
