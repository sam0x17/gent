//! Freeze the application work visible when a verified pair of data streams is
//! first fenced. The queue has no durable enqueue clock. Capture identities in
//! the fence transaction so equal timestamps and reused SQLite rowids are safe.
use super::*;

pub(in crate::store) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS restore_application_fences(
            peer TEXT PRIMARY KEY, outgoing BLOB NOT NULL, incoming BLOB NOT NULL,
            local_restored INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS restore_uncertain_messages(
            message TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE);
         CREATE TABLE IF NOT EXISTS restore_fenced_wakes(
            message TEXT PRIMARY KEY REFERENCES wake_dispatches(message_id) ON DELETE CASCADE,
            peer TEXT NOT NULL, outgoing BLOB NOT NULL, incoming BLOB NOT NULL);
         CREATE VIEW IF NOT EXISTS restore_fenced_wake_turns(agent,turn) AS
            SELECT w.agent,json_extract(w.payload,'$.submission_id')
              FROM restore_fenced_wakes f JOIN wake_dispatches w ON w.message_id=f.message
            UNION ALL
            SELECT w.agent,json_extract(w.payload,'$.direct.turn_id')
              FROM restore_fenced_wakes f JOIN wake_dispatches w ON w.message_id=f.message;",
    )?;
    Ok(())
}

/// Call on BOTH endpoints at the first authenticated fence for the *old* pair,
/// before replacing network_links. Only the restored endpoint has an unreliable
/// local inbox/wake journal. A retry for the same pair preserves later work.
pub(in crate::store) fn fence(
    tx: &Connection,
    state: &VerifiedState,
    me: &str,
    peer: &str,
    outgoing: &[u8],
    incoming: &[u8],
    local_restored: bool,
) -> Result<()> {
    ensure!(
        !tx.is_autocommit(),
        "application fence requires the link transaction"
    );
    let key = state
        .state()
        .nodes
        .get(peer)
        .context("unknown restore peer")?
        .signing_key;
    ensure!(tx.prepare_cached(
        "SELECT 1 FROM network_links WHERE peer=?1 AND peer_key=?2 AND outgoing=?3 AND incoming=?4"
    )?.exists(params![peer, key, outgoing, incoming])?,
        "restore fence requires the pinned old peer and data streams");
    let prior: Option<bool> = tx.query_row(
        "SELECT local_restored FROM restore_application_fences WHERE peer=?1 AND outgoing=?2 AND incoming=?3",
        params![peer,outgoing,incoming], |row|row.get(0),
    ).optional()?;
    if prior == Some(true) || (prior == Some(false) && !local_restored) {
        return Ok(());
    }
    tx.execute(
        "INSERT OR REPLACE INTO restore_application_fences VALUES(?1,?2,?3,?4)",
        params![peer, outgoing, incoming, local_restored],
    )?;

    // Completed local events may have left the queue before the snapshot.
    // An unacknowledged sender cannot distinguish those from an undelivered
    // message. On the restored receiver an old pending inbox item may already
    // have triggered native execution (also possible for an open, acked turn).
    let nodes_on = |host: &str| -> Result<String> {
        let nodes: Vec<_> = state
            .state()
            .nodes
            .iter()
            .filter(|(id, member)| member.hosted_by.as_ref().unwrap_or(id).as_str() == host)
            .map(|(id, _)| id)
            .collect();
        Ok(serde_json::to_string(&nodes)?)
    };
    let local = nodes_on(me)?;
    let remote = nodes_on(peer)?;
    // Delivery can already be acknowledged while this copy lacks a later
    // native attempt. Keep the claim itself intact, including late submission
    // evidence. Its message ID binds both native turn lookups to this fence.
    let wakes = if local_restored {
        tx.execute(
            "INSERT OR IGNORE INTO restore_fenced_wakes(message,peer,outgoing,incoming)
             SELECT w.message_id,?3,?4,?5 FROM wake_dispatches w
             JOIN messages m ON m.id=w.message_id AND m.recipient=w.agent
             JOIN agents s ON s.id=m.sender JOIN agents r ON r.id=m.recipient
             WHERE s.node_id IN (SELECT value FROM json_each(?2))
               AND r.node_id IN (SELECT value FROM json_each(?1))",
            params![local, remote, peer, outgoing, incoming],
        )?
    } else {
        0
    };
    let changed = tx.execute(
        "WITH local AS (SELECT value FROM json_each(?1)), remote AS (SELECT value FROM json_each(?2))
         INSERT OR IGNORE INTO restore_uncertain_messages(message)
         SELECT m.id FROM messages m JOIN agents s ON s.id=m.sender JOIN agents r ON r.id=m.recipient
         WHERE ((?4 AND s.node_id IN local AND r.node_id IN remote)
             OR (?3 AND s.node_id IN remote AND r.node_id IN local))
           AND (m.acknowledged=0 OR EXISTS(SELECT 1 FROM relay_turns t
                WHERE t.id=m.id AND t.final_message IS NULL AND t.closed_reason IS NULL))",
        params![local, remote, local_restored, prior.is_none()],
    )?;
    if changed > 0 || wakes > 0 {
        tx.execute("UPDATE hosted_checkpoints SET revision=revision+1 WHERE node IN
            (SELECT s.node_id FROM restore_uncertain_messages u JOIN messages m ON m.id=u.message
             JOIN agents s ON s.id=m.sender JOIN agents r ON r.id=m.recipient WHERE r.node_id IN (SELECT value FROM json_each(?2))
             UNION SELECT r.node_id FROM restore_uncertain_messages u JOIN messages m ON m.id=u.message
             JOIN agents s ON s.id=m.sender JOIN agents r ON r.id=m.recipient WHERE s.node_id IN (SELECT value FROM json_each(?2))
             UNION SELECT r.node_id FROM restore_fenced_wakes f JOIN wake_dispatches w ON w.message_id=f.message
             JOIN agents r ON r.id=w.agent WHERE f.peer=?3 AND f.outgoing=?4 AND f.incoming=?5)
            AND node IN (SELECT value FROM json_each(?1))", params![local,remote,peer,outgoing,incoming])?;
    }
    if prior.is_some() {
        // The old queue was retired at the first fence. Only inbound execution
        // evidence changed when this side subsequently proved its own rollback.
        return Ok(());
    }
    // Keep the existing event retry keys with their original expiry; a retry
    // must not encrypt an old request again. These are deduplication records,
    // never evidence of acknowledgment, work or successful submission.
    tx.execute(
        "INSERT OR IGNORE INTO network_sent(id,traffic,retire_after)
         SELECT id,traffic,retire_after FROM network_events WHERE peer=?1 AND announcement=0",
        [peer],
    )?;
    tx.execute(
        "DELETE FROM hosted_event_gates WHERE id IN
        (SELECT id FROM network_events WHERE peer=?1)",
        [peer],
    )?;
    tx.execute("DELETE FROM network_events WHERE peer=?1", [peer])?;
    tx.execute("DELETE FROM network_partial WHERE group_id=?1", [incoming])?;
    tx.execute("DELETE FROM inbox WHERE group_id=?1", [incoming])?;
    tx.execute("DELETE FROM stream_pending WHERE group_id=?1", [incoming])?;
    Ok(())
}

pub(in crate::store) fn uncertain(db: &Connection, message: &str) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT 1 FROM restore_uncertain_messages WHERE message=?1")?
        .exists([message])?)
}
