//! Reclaim expired history inside the transaction admitting the next message.
//! Access order is local to this store. Imported and pre-upgrade exchanges
//! fall back to their original deadline until somebody uses them here.
use super::*;

const HIGH_MESSAGES: u64 = MAX_MESSAGES * 15 / 16;
const HIGH_BYTES: u64 = MAX_MESSAGE_BYTES * 15 / 16;

pub(in crate::store) fn touch(db: &Connection, exchange: &str, timestamp: i64) -> Result<()> {
    // A new rowid orders multiple accesses in the same clock second.
    db.execute(
        "INSERT OR REPLACE INTO exchange_access(exchange_id,last_used) VALUES(?1,?2)",
        params![exchange, timestamp],
    )?;
    Ok(())
}

fn near_capacity(messages: u64, bytes: u64) -> bool {
    messages >= HIGH_MESSAGES || bytes >= HIGH_BYTES
}

pub(super) fn status(db: &Connection, messages: u64, bytes: u64) -> Result<Value> {
    let (removed, rejected): (u64, u64) = db.query_row(
        "SELECT removed, rejected FROM history_pressure WHERE singleton=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(json!({"near_capacity":near_capacity(messages,bytes),
        "maintenance_messages":HIGH_MESSAGES, "maintenance_bytes":HIGH_BYTES,
        "messages_retired":removed,"incoming_rejected":rejected}))
}

pub(super) fn maintain(db: &Connection, timestamp: i64) -> Result<()> {
    let (messages, bytes) = usage(db)?;
    if near_capacity(messages, bytes) {
        reclaim(db, timestamp, 0, 0)?;
    }
    Ok(())
}

pub(in crate::store) fn make_room(db: &Connection, timestamp: i64, bytes: usize) -> Result<bool> {
    let (count, used) = usage(db)?;
    let incoming = bytes as u64;
    if incoming > MAX_MESSAGE_BYTES {
        return Ok(false);
    }
    let need_count = (count + 1).saturating_sub(MAX_MESSAGES);
    let need_bytes = (used + incoming).saturating_sub(MAX_MESSAGE_BYTES);
    if need_count == 0 && need_bytes == 0 {
        return Ok(true);
    }
    reclaim(db, timestamp, need_count, need_bytes)
}

fn reclaim(
    db: &Connection,
    timestamp: i64,
    mut need_count: u64,
    mut need_bytes: u64,
) -> Result<bool> {
    let legacy_until: i64 = db.query_row(
        "SELECT legacy_until FROM request_clock WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    let mut selected = Vec::new();
    let mut removed = 0u64;
    let maintenance = need_count == 0 && need_bytes == 0;
    {
        let mut query = db.prepare(
            "SELECT e.id FROM exchanges e LEFT JOIN exchange_access a ON a.exchange_id=e.id
             WHERE e.expires_at<=?1
             ORDER BY COALESCE(a.last_used,e.expires_at-?2),a.rowid,e.expires_at,e.id",
        )?;
        let mut pinned = db.prepare(
            "SELECT 1 FROM direct_file_transfers WHERE message_id=?1
                AND (state IN ('offered','accepted') OR pending_ack=1)
             UNION ALL SELECT 1 FROM hosted_message_gates WHERE id=?1",
        )?;
        for id in query.query_map(params![timestamp, EXCHANGE_TTL_SECONDS], |r| r.get(0))? {
            let candidate = Exchange::load(db, id?)?;
            // A reply has its own request ID. Check every ID against the
            // latest possible end of remote admission, including a changed
            // creation time. Never let early cleanup reopen a request.
            let mut protected = false;
            for (message, request, _) in &candidate.rows {
                let until = requests::issued(request).map_or(legacy_until, |issued| {
                    issued + requests::LIFETIME + EXCHANGE_TTL_SECONDS
                });
                if timestamp < until || pinned.exists([message])? {
                    protected = true;
                    break;
                }
            }
            if protected || candidate.rows.is_empty() {
                continue;
            }
            removed += candidate.rows.len() as u64;
            need_count = need_count.saturating_sub(candidate.rows.len() as u64);
            for (_, _, size) in &candidate.rows {
                need_bytes = need_bytes.saturating_sub(*size);
            }
            selected.push(candidate);
            if (maintenance && selected.len() == BATCH)
                || (!maintenance && need_count == 0 && need_bytes == 0)
            {
                break;
            }
        }
    }
    // A protected-only refusal must not partially discard history. Selection
    // ends before any mutation, including for a multi-exchange byte deficit.
    if need_count > 0 || need_bytes > 0 {
        return Ok(false);
    }
    for entry in selected {
        entry.retire(db, false)?;
    }
    if removed > 0 {
        db.execute(
            "UPDATE history_pressure SET removed=removed+?1 WHERE singleton=1",
            [removed],
        )?;
    }
    Ok(true)
}
