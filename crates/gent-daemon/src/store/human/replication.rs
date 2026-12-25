//! One account inbox, replicated within the enrolled administration mesh.
//! Only negotiated native peers receive these records, never the web checkpoint.
//! Durable per-link cursors advance in the transaction queuing the encrypted
//! stream. Rotating the link (including recovery) replays the current records.
use super::{placement::rank, *};
use crate::messages::{
    Event,
    wire::{
        INBOX_CAPABILITY, INBOX_DELETE_CAPABILITY, INBOX_TAG_LIFETIME_CAPABILITY,
        INBOX_TAGS_CAPABILITY,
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
        let projection = match self.wire_version(peer)? {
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
        // Replay once when a peer gains richer tag metadata. The same-clock merge
        // enriches old settings without duplicating messages or alerts.
        if previous.is_some_and(|level| level < projection)
            && (previous != Some(2)
                || self
                    .db
                    .prepare_cached("SELECT 1 FROM human_items WHERE deleted=1")?
                    .exists([])?)
        {
            cursor = 0;
        }
        let mut records = Vec::new();
        let mut bytes = 0;
        let mut q = self.db.prepare(if projection == 3 {
            "SELECT seq,clock,origin,doc FROM human_latest WHERE seq>?1 ORDER BY seq LIMIT 65"
        } else if projection == 2 {
            "SELECT seq,clock,origin,doc FROM human_current WHERE seq>?1 ORDER BY seq LIMIT 65"
        } else if projection == 1 {
            "SELECT seq,clock,origin,doc FROM human_records WHERE seq>?1 ORDER BY seq LIMIT 65"
        } else {
            "SELECT seq,clock,origin,doc FROM human_items WHERE seq>?1 ORDER BY seq LIMIT 65"
        })?;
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
        let event = Uuid::new_v4();
        let batch = serde_json::to_value(Batch {
            scope: self.human_scope(),
            availability,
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
        self.db.execute(
            "INSERT INTO human_advertised(peer,link,availability,styled) VALUES(?1,?2,?3,?4)
             ON CONFLICT(peer) DO UPDATE SET link=excluded.link,availability=excluded.availability,styled=excluded.styled",
            params![peer, link, rank(availability), projection],
        )?;
        self.db.execute_batch("RELEASE inbox_batch")?;
        Ok(())
    }

    pub(in crate::store) fn receive_human(&self, peer: &str, value: Value) -> Result<()> {
        if !self.inbox_link_allowed(peer) {
            return Ok(());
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
