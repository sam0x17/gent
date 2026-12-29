//! Event deduplication follows message expiry or registration generations.
//! Legacy IDs and timeless configuration/mesh operations retain their records.
use super::*;

const CLEAN_BATCH: usize = 256;
const MAX_EVENTS: u64 = 16384;
const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_RETRIES: u64 = 131072;
// Old clients retained a week of address announcements in this same
// ledger. Keep room for presence, directory and setup during the upgrade
// and prevent activity snapshots from consuming that room afterwards.
const CONTROL_RETRIES: u64 = MAX_RETRIES + 16384;
const MAX_ANNOUNCEMENTS: u64 = 65536;

#[cfg(test)]
mod tests;

pub(super) fn schema(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    for table in ["network_events", "network_sent"] {
        let columns = tx
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (name, definition) in [
            ("traffic", "TEXT NOT NULL DEFAULT 'legacy'"),
            ("retire_after", "INTEGER"),
        ] {
            if !columns.iter().any(|c| c == name) {
                tx.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {name} {definition}"
                ))?;
            }
        }
        if table == "network_events" && !columns.iter().any(|c| c == "announcement") {
            tx.execute_batch(
                "ALTER TABLE network_events ADD COLUMN announcement INTEGER NOT NULL DEFAULT 0",
            )?;
        }
        if table == "network_events" && !columns.iter().any(|c| c == "compress") {
            tx.execute_batch(
                "ALTER TABLE network_events ADD COLUMN compress INTEGER NOT NULL DEFAULT 0",
            )?;
        }
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS network_announcements (
        peer TEXT NOT NULL,agent TEXT NOT NULL,generation INTEGER NOT NULL,PRIMARY KEY(peer,agent));
        CREATE INDEX IF NOT EXISTS network_sent_retirement ON network_sent(retire_after);
        CREATE INDEX IF NOT EXISTS network_sent_traffic ON network_sent(traffic);
        CREATE INDEX IF NOT EXISTS network_event_traffic ON network_events(traffic);",
    )?;
    tx.commit()?;
    Ok(())
}

fn queued(db: &Connection, traffic: &str) -> Result<(u64, u64, u64)> {
    // Unclassified legacy rows consume both reserves until they can drain.
    Ok(db.query_row(
        "SELECT COUNT(*),COALESCE(SUM(length(body)),0),
        COALESCE(SUM(announcement=0),0)
        FROM network_events WHERE traffic IN (?1,'legacy')",
        [traffic],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}

fn completed(db: &Connection, traffic: &str) -> Result<u64> {
    Ok(db.query_row(
        "SELECT COUNT(*) FROM network_sent WHERE traffic IN (?1,'legacy')",
        [traffic],
        |r| r.get(0),
    )?)
}

#[derive(Debug)]
pub(in crate::store) struct QueueFull(String);
impl std::fmt::Display for QueueFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for QueueFull {}

fn capacity(db: &Connection, traffic: &str, bytes: usize, retry_limit: Option<u64>) -> Result<()> {
    let (events, used, pending) = queued(db, traffic)?;
    if events >= MAX_EVENTS || used.saturating_add(bytes as u64) > MAX_BYTES {
        return Err(QueueFull(format!("{traffic} node event queue quota exhausted; inspect gent history status and let pending delivery drain")).into());
    }
    // An unfiltered COUNT uses SQLite's b-tree count. Only walk the class
    // index when the entire table could fill this class's remaining slots.
    if let Some(limit) = retry_limit {
        let total: u64 = db.query_row("SELECT COUNT(*) FROM network_sent", [], |r| r.get(0))?;
        if pending + total >= limit && pending + completed(db, traffic)? >= limit {
            return Err(QueueFull(format!("{traffic} node event retry quota exhausted; inspect gent history status and clean expired history; legacy retries remain retained")).into());
        }
    }
    Ok(())
}

impl StoreSession<'_> {
    pub(super) fn enqueue_event(
        &self,
        peer: &str,
        id: Uuid,
        event: Event,
        subject: Option<&str>,
        receipt_expires: Option<i64>,
    ) -> Result<()> {
        let timestamp = requests::clock(self.db, self.timestamp)?;
        let id = id.to_string();
        if self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM network_sent WHERE id=?1)
            OR EXISTS(SELECT 1 FROM network_events WHERE id=?1)",
            [&id],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        // Registration generations, Inbox cursors and dashboard revisions
        // already suppress duplicate snapshots. Direct announcements use
        // fresh random IDs and commit direct_advertised with their queue row.
        // All four still count towards the pending event and byte limits.
        let (traffic, deadline, retry_limit) = match &event {
            Event::Message { message, .. } => ("data", Some(message.expires_at), Some(MAX_RETRIES)),
            Event::Receipt { .. } => (
                "data",
                Some(receipt_expires.context("receipt lacks a retention deadline")?),
                Some(MAX_RETRIES),
            ),
            Event::HumanInbox { .. } => ("data", None, None),
            Event::Dashboard { .. } | Event::Registration { .. } => ("control", None, None),
            Event::ConversationActivity { .. } => {
                ("control", Some(timestamp + 86400), Some(MAX_RETRIES))
            }
            Event::Direct { address } => ("control", Some(address.expires_at), None),
            _ => ("control", None, Some(CONTROL_RETRIES)),
        };
        let announcement = match &event {
            Event::Registration { agent } => Some((agent.id.clone(), agent.generation)),
            _ => None,
        };
        let deadline = if matches!(event, Event::Presence { .. } | Event::Directory { .. }) {
            // Probe ownership lives in one persistent row per peer. These
            // transport retry IDs need only a short deduplication window;
            // forgotten replies can never match a later random challenge.
            Some(timestamp + presence::RETRY_RETENTION)
        } else {
            deadline
                .map(|expiry| {
                    expiry
                        .checked_add(history::RETENTION)
                        .context("event retention deadline overflow")
                })
                .transpose()?
        };
        // Replayed expired messages must not recreate negative receipts forever.
        // The same check prevents old local message snapshots from requeueing.
        if deadline.is_some_and(|d| d <= timestamp) {
            return Ok(());
        }
        if let Some((agent, generation)) = &announcement {
            let previous: Option<u64> = self
                .db
                .query_row(
                    "SELECT generation FROM network_announcements WHERE peer=?1 AND agent=?2",
                    params![peer, agent],
                    |r| r.get(0),
                )
                .optional()?;
            if previous.is_some_and(|g| g >= *generation) {
                return Ok(());
            }
            if previous.is_none() {
                let count: u64 =
                    self.db
                        .query_row("SELECT COUNT(*) FROM network_announcements", [], |r| {
                            r.get(0)
                        })?;
                ensure!(
                    count < MAX_ANNOUNCEMENTS,
                    "registration announcement quota exhausted; inspect gent history status"
                );
            }
        }
        if !matches!(event, Event::Presence { .. } | Event::Direct { .. }) {
            self.request_presence(peer)?;
        }
        let negotiated = self.wire_version(peer)?;
        if let Event::ConfigurationRequest { edit, .. } = &event
            && edit.suspension_review().is_some()
        {
            ensure!(
                negotiated >= messages::wire::WEB_SUSPENSION_REVIEW_CAPABILITY,
                "configuration writer must confirm support for reviewed carrier suspension"
            );
        }
        // Only a published document needs V12. Ordinary records remain readable
        // by a V11 peer even if its daemon rolls back after enqueue.
        let compatible = negotiated.min(messages::wire::MESSAGE_DATES_VERSION);
        let version = if matches!(event, Event::HumanInbox { .. }) {
            ensure!(
                negotiated >= messages::wire::INBOX_CAPABILITY,
                "inbox peer needs update"
            );
            messages::wire::PUBLICATION_VERSION
        } else if matches!(&event, Event::Directory { envelope } if matches!(envelope.as_ref(), crate::messages::directory::Envelope::Push { .. }))
        {
            ensure!(negotiated >= 4, "directory push requires a version 4 peer");
            compatible
        } else if matches!(&event, Event::Dashboard { html: Some(_), .. }) {
            ensure!(
                negotiated >= messages::wire::PUBLICATION_VERSION,
                "published HTML requires protocol 12"
            );
            messages::wire::PUBLICATION_VERSION
        } else if matches!(&event, Event::Dashboard { .. }) {
            // Dashboard bytes can outlive the capability proof. Both V9 and
            // V10 readers can consume this record after a receiver rollback.
            ensure!(
                negotiated >= messages::wire::DASHBOARD_VERSION,
                "dashboard requires protocol 9"
            );
            messages::wire::DASHBOARD_VERSION
        } else if matches!(&event, Event::Presence { .. }) && negotiated < 4 {
            1
        } else if matches!(&event, Event::Directory { .. }) {
            3
        } else {
            compatible
        };
        let directory = (version >= 4)
            .then(|| {
                self.outgoing_directory(peer, version, matches!(&event, Event::Directory { .. }))
            })
            .transpose()?;
        let compress = negotiated >= messages::wire::ZSTD_VERSION && event.permits_compression();
        let body = serde_json::to_vec(&Record {
            version,
            authority: self.state.checkpoint().clone(),
            directory: directory.clone(),
            event,
        })?;
        ensure!(
            body.len() <= MAX_RECORD_BYTES,
            "node event exceeds transport record limit"
        );
        clean(self.db, timestamp, false)?;
        capacity(self.db, traffic, body.len(), retry_limit)?;
        self.db.execute("INSERT INTO network_events(id,peer,body,subject,traffic,retire_after,announcement,compress) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![id,peer,body,subject,traffic,deadline,retry_limit.is_none(),compress])?;
        if let Some(snapshot) = directory {
            self.directory_admitted(peer, &snapshot)?;
        }
        if let Some((agent, generation)) = announcement {
            // The durable queue and its greatest admitted generation commit
            // together. A failed enqueue never suppresses a future retry.
            self.db.execute("INSERT INTO network_announcements VALUES(?1,?2,?3)
                ON CONFLICT(peer,agent) DO UPDATE SET generation=MAX(generation,excluded.generation)",
                params![peer,agent,generation])?;
        }
        Ok(())
    }
}

/// The caller commits this with deletion/advancement of the pending event.
pub(super) fn finish(db: &Connection, id: Uuid) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO network_sent(id,traffic,retire_after)
        SELECT id,traffic,retire_after FROM network_events WHERE id=?1 AND announcement=0",
        [id.to_string()],
    )?;
    Ok(())
}

pub(in crate::store) fn clean(db: &Connection, timestamp: i64, dry_run: bool) -> Result<usize> {
    let ids = db
        .prepare(
            "SELECT id FROM network_sent WHERE retire_after<=?1
        AND NOT EXISTS(SELECT 1 FROM network_events WHERE id=network_sent.id)
        ORDER BY retire_after,id LIMIT ?2",
        )?
        .query_map(params![timestamp, CLEAN_BATCH], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !dry_run {
        for id in &ids {
            db.execute("DELETE FROM network_sent WHERE id=?1", [id])?;
        }
    }
    Ok(ids.len())
}

pub(in crate::store) fn status(db: &Connection, timestamp: i64) -> Result<Value> {
    let mut classes = serde_json::Map::new();
    for class in ["data", "control"] {
        let (events, bytes, pending) = queued(db, class)?;
        let mut usage = json!({"queued_events":events,"queued_bytes":bytes,"retry_slots":pending + completed(db, class)?,
            "max_queued_events":MAX_EVENTS,"max_queued_bytes":MAX_BYTES,"max_retry_slots":MAX_RETRIES});
        if class == "control" {
            usage["max_retry_slots"] = json!(CONTROL_RETRIES);
            usage["activity_retry_limit"] = json!(MAX_RETRIES);
        }
        classes.insert(class.into(), usage);
    }
    let (sent,legacy,due,announcements):(u64,u64,u64,u64)=db.query_row("SELECT COUNT(*),COALESCE(SUM(traffic='legacy'),0),
        COALESCE(SUM(retire_after<=?1 AND NOT EXISTS(SELECT 1 FROM network_events WHERE id=network_sent.id)),0),
        (SELECT COUNT(*) FROM network_announcements) FROM network_sent",[timestamp],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    Ok(
        json!({"traffic":classes,"sent_retries":sent,"legacy_sent_retries":legacy,"sent_retries_due":due,
        "announcement_watermarks":announcements,"max_announcement_watermarks":MAX_ANNOUNCEMENTS,"cleanup_batch_limit":CLEAN_BATCH}),
    )
}
