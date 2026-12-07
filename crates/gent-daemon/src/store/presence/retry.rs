//! A confirmed outbound packet can leave an older responder accumulating
//! replies on a stalled return stream. Allow one speculative replacement
//! until this node commits a newer packet on that peer's incoming data stream.
use super::*;

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS presence_probe_budget(
            peer TEXT PRIMARY KEY REFERENCES network_links(peer) ON DELETE CASCADE,
            peer_key BLOB NOT NULL, outgoing BLOB NOT NULL, incoming BLOB NOT NULL,
            spent_head INTEGER CHECK(spent_head>=0));
         INSERT OR IGNORE INTO presence_probe_budget(peer,peer_key,outgoing,incoming)
         SELECT l.peer,l.peer_key,l.outgoing,l.incoming FROM node_presence p
         JOIN network_links l USING(peer,peer_key) WHERE p.challenge IS NOT NULL;",
    )?;
    Ok(())
}

/// Called in the enqueue transaction, after checking reliable outbound delivery.
/// A first probe on a replacement pair and a new probe after a fresh matching
/// reply both start with an unused retry. A late reply can release its nonce,
/// but only its actual incoming sequence can replenish a spent retry.
pub(super) fn reserve(db: &Connection, peer: &str, replacing: bool) -> Result<bool> {
    let changed = db.execute(
        "WITH current_link AS (
            SELECT l.peer,l.peer_key,l.outgoing,l.incoming,s.head,b.spent_head,p.failed_at,
                   b.peer IS NOT NULL AND (l.peer_key,l.outgoing,l.incoming)
                       <> (b.peer_key,b.outgoing,b.incoming) AS new_pair
            FROM network_links l LEFT JOIN presence_probe_budget b USING(peer)
            LEFT JOIN node_presence p ON p.peer=l.peer AND p.peer_key=l.peer_key
            LEFT JOIN streams s ON s.group_id=l.incoming AND s.purpose='data'
                AND s.writer=l.peer AND s.writer_key=l.peer_key
            WHERE l.peer=?1)
         INSERT OR REPLACE INTO presence_probe_budget(peer,peer_key,outgoing,incoming,spent_head)
         SELECT peer,peer_key,outgoing,incoming,
                CASE WHEN new_pair THEN NULL WHEN ?2 THEN head
                     WHEN failed_at IS NOT NULL THEN spent_head END
         FROM current_link WHERE NOT ?2 OR (head IS NOT NULL
             AND (new_pair OR spent_head IS NULL OR head>spent_head))",
        params![peer, replacing],
    )?;
    Ok(changed == 1)
}
