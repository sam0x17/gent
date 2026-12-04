//! Each native participant records its own observations in the transfer transaction.
use super::*;

const HEARTBEAT_SECONDS: i64 = 300;

pub(super) fn schema(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS direct_file_checkin_cursors(
            message_id TEXT PRIMARY KEY REFERENCES direct_file_transfers(message_id) ON DELETE CASCADE,
            state TEXT NOT NULL, bucket INTEGER NOT NULL, next_at INTEGER);
         CREATE INDEX IF NOT EXISTS direct_file_checkin_due ON direct_file_checkin_cursors(next_at)
            WHERE next_at IS NOT NULL;
         CREATE TABLE IF NOT EXISTS direct_file_checkins(
            event_id INTEGER PRIMARY KEY AUTOINCREMENT,
            message_id TEXT NOT NULL REFERENCES direct_file_transfers(message_id) ON DELETE CASCADE,
            local_chat TEXT NOT NULL, direction TEXT NOT NULL, name TEXT NOT NULL, state TEXT NOT NULL,
            transferred_bytes TEXT NOT NULL, size_bytes TEXT NOT NULL, created_at INTEGER NOT NULL,
            progress INTEGER NOT NULL, heartbeat INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS direct_file_checkins_transfer ON direct_file_checkins(message_id);
         CREATE UNIQUE INDEX IF NOT EXISTS direct_file_checkins_heartbeat ON direct_file_checkins(message_id)
            WHERE heartbeat=1;",
    )?;
    // On upgrade, adopt only unfinished transfers. A restart retains the last
    // observed state and timer even after the delivery worker drained its rows.
    let jobs = tx.prepare(
        "SELECT message_id,deadline FROM direct_file_transfers t WHERE state IN ('offered','accepted')
         AND NOT EXISTS(SELECT 1 FROM direct_file_checkin_cursors c WHERE c.message_id=t.message_id)",
    )?.query_map([], |r| Ok((r.get::<_, String>(0)?,r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !jobs.is_empty() {
        let timestamp = requests::diagnostic_clock(&tx, now())?;
        for (id, deadline) in jobs {
            if deadline > timestamp {
                observe(&tx, &id, timestamp)?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// Called inside the transaction that changed the transfer. A chunk that stays
/// in the same 10% bucket before the heartbeat deadline only reads the cursor.
pub(super) fn observe(db: &Connection, id: &str, timestamp: i64) -> Result<bool> {
    let (state, bytes, size, last_state, last_bucket, next_at) = db
        .prepare_cached(
            "SELECT t.state,t.transferred_bytes,
            t.size_bytes,c.state,c.bucket,c.next_at
         FROM direct_file_transfers t LEFT JOIN direct_file_checkin_cursors c USING(message_id)
         WHERE t.message_id=?1",
        )?
        .query_row([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<u8>>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        })?;
    let bytes: u64 = bytes.parse()?;
    let size: u64 = size.parse()?;
    ensure!(bytes <= size, "invalid direct file check-in cursor");
    let active = matches!(state.as_str(), "accepted" | "offered");
    let state = if state == "accepted" && bytes > 0 {
        "transferring"
    } else {
        &state
    };
    let bucket = (u128::from(bytes) * 10)
        .checked_div(u128::from(size))
        .unwrap_or(0) as u8;
    let progress = last_state.as_deref() == Some(state);
    let heartbeat = progress && last_bucket == Some(bucket);
    if heartbeat && next_at.is_none_or(|due| timestamp < due) {
        return Ok(false);
    }

    // Supersede an undelivered timer snapshot with a fresh ID so a prior ack
    // cannot delete its replacement. Lifecycle and bucket snapshots stay ordered.
    db.execute(
        "DELETE FROM direct_file_checkins WHERE message_id=?1 AND heartbeat=1",
        [id],
    )?;
    db.execute(
        "INSERT INTO direct_file_checkins(message_id,local_chat,direction,name,state,
            transferred_bytes,size_bytes,created_at,progress,heartbeat)
         SELECT message_id,CASE direction WHEN 'send' THEN json_extract(binding,'$.sender.chat')
                ELSE json_extract(binding,'$.recipient.chat') END,direction,json_extract(binding,'$.descriptor.name'),
                ?2,?3,size_bytes,?4,?5,?6 FROM direct_file_transfers WHERE message_id=?1",
        params![id,state,bytes.to_string(),timestamp,progress,heartbeat],
    )?;
    let next_at = active.then(|| timestamp.saturating_add(HEARTBEAT_SECONDS));
    db.execute(
        "INSERT INTO direct_file_checkin_cursors(message_id,state,bucket,next_at) VALUES(?1,?2,?3,?4)
         ON CONFLICT(message_id) DO UPDATE SET state=excluded.state,bucket=excluded.bucket,next_at=excluded.next_at",
        params![id,state,bucket,next_at],
    )?;
    Ok(true)
}

/// Range operations also run outside the RPC dispatcher. Notify the local
/// worker only after its new outbox row is durable.
pub(super) fn commit(
    wakeup: &tokio::sync::Notify,
    id: &str,
    timestamp: i64,
    changed: bool,
    tx: rusqlite::Transaction<'_>,
) -> Result<()> {
    let queued = changed && observe(&tx, id, timestamp)?;
    tx.commit()?;
    if queued {
        wakeup.notify_one();
    }
    Ok(())
}

impl StoreSession<'_> {
    pub(in crate::store) fn direct_file_checkin_allowed(
        &self,
        id: &str,
        chat: &str,
        direction: &str,
    ) -> Result<bool> {
        let Some(row) = Row::load(self.db, id)? else {
            return Ok(false);
        };
        if row.direction != direction
            || row.local().chat != chat
            || row.local().node != self.identity.node.id()
        {
            return Ok(false);
        }
        self.file_grant_allowed(&row.binding)
    }
}

impl Store {
    pub(crate) fn next_direct_file_checkin_at(&self) -> Result<Option<i64>> {
        Ok(self.db.query_row(
            "SELECT min(due) FROM (SELECT min(next_at) AS due FROM direct_file_checkin_cursors WHERE next_at IS NOT NULL
             UNION ALL SELECT min(deadline) FROM direct_file_transfers WHERE state IN ('offered','accepted'))",
            [], |r| r.get(0),
        )?)
    }

    pub(crate) fn direct_file_checkin_tick(&mut self) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let timestamp = requests::diagnostic_clock(&tx, now())?;
        expire(&tx, timestamp)?;
        let due = tx.prepare_cached("SELECT message_id FROM direct_file_checkin_cursors WHERE next_at<=?1 ORDER BY next_at,message_id")?
            .query_map([timestamp], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for id in due {
            observe(&tx, &id, timestamp)?;
        }
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn expire(db: &Connection, timestamp: i64) -> Result<bool> {
    let ids = db.prepare_cached(
        "UPDATE direct_file_transfers SET state='expired',deadline=?2,cleanup=(direction='receive')
         WHERE state IN ('accepted','offered') AND deadline<=?1 RETURNING message_id",
    )?.query_map(params![timestamp,timestamp+IDLE_SECONDS], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in &ids {
        observe(db, id, timestamp)?;
    }
    Ok(!ids.is_empty())
}
