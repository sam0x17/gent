//! Bound compatibility batches in the reverse ordered stream per peer. A
//! transport receipt releases capacity; it never establishes fresh presence.
use super::*;

// Permit successive fresh probes while the reverse transport acknowledgment is delayed.
const BATCH_WINDOW: usize = 4;

pub(super) fn schema(db: &Connection) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    if tx.table_exists(None, "presence_reply_batches")? {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE TABLE presence_reply_batches(
            peer TEXT PRIMARY KEY REFERENCES network_links(peer) ON DELETE CASCADE,
            through INTEGER NOT NULL DEFAULT -1, batches INTEGER NOT NULL DEFAULT 0, deferred TEXT, revision INTEGER);
         CREATE TABLE presence_reply_events(
            id TEXT PRIMARY KEY REFERENCES network_events(id) ON DELETE CASCADE,
            peer TEXT NOT NULL REFERENCES presence_reply_batches(peer) ON DELETE CASCADE);
         CREATE INDEX presence_reply_peer ON presence_reply_events(peer);
         CREATE INDEX presence_reply_deferred ON presence_reply_batches(peer) WHERE deferred IS NOT NULL;
         CREATE VIEW ready_presence_replies AS
            SELECT b.peer,b.deferred,b.revision,l.peer_key,
                CASE WHEN b.through<=COALESCE(c.sequence,-1) AND NOT EXISTS(
                    SELECT 1 FROM presence_reply_events e WHERE e.peer=b.peer)
                THEN 0 ELSE b.batches END AS outstanding
            FROM presence_reply_batches b
            JOIN network_links l ON l.peer=b.peer
            LEFT JOIN stream_confirmed c ON c.group_id=l.outgoing;
         CREATE TRIGGER presence_reply_sealed AFTER DELETE ON presence_reply_events
         WHEN NOT EXISTS(SELECT 1 FROM presence_reply_events WHERE peer=OLD.peer)
         BEGIN
            UPDATE presence_reply_batches SET through=MAX(through,COALESCE(
                (SELECT s.head FROM network_links l JOIN streams s ON s.group_id=l.outgoing
                 WHERE l.peer=OLD.peer),-1)) WHERE peer=OLD.peer;
         END;
         CREATE TRIGGER presence_reply_cutover AFTER UPDATE OF outgoing,incoming,peer_key ON network_links
         WHEN NEW.outgoing<>OLD.outgoing OR NEW.incoming<>OLD.incoming OR NEW.peer_key<>OLD.peer_key
         BEGIN
            UPDATE presence_reply_batches SET through=-1,deferred=NULL,revision=NULL WHERE peer=NEW.peer;
         END;",
    )?;
    // Already sealed legacy ciphertext has no searchable event type. Cover the
    // existing head once, and tag legacy replies still waiting to be sealed.
    tx.execute(
        "INSERT INTO presence_reply_batches(peer,through,batches)
            SELECT l.peer,CASE WHEN s.head>0 THEN s.head ELSE -1 END,?1
            FROM network_links l LEFT JOIN streams s ON s.group_id=l.outgoing",
        [BATCH_WINDOW],
    )?;
    tx.execute_batch(
        "INSERT INTO presence_reply_events(id,peer)
            SELECT e.id,e.peer FROM network_events e JOIN presence_reply_batches b USING(peer)
            WHERE e.subject IS NULL AND CASE WHEN json_valid(CAST(e.body AS TEXT)) THEN
                json_extract(CAST(e.body AS TEXT),'$.event.kind')='presence' AND
                json_extract(CAST(e.body AS TEXT),'$.event.reply')=1 ELSE 0 END;",
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn receive(session: &StoreSession<'_>, peer: &str, challenge: Uuid) -> Result<()> {
    let db = session.db;
    let key: PublicKey = db.query_row(
        "SELECT peer_key FROM network_links WHERE peer=?1",
        [peer],
        |r| r.get(0),
    )?;
    network::active_peer(&session.state, peer, &key, session.timestamp)?;
    ensure!(
        session.state.may_exchange_data(session.identity.node.id()),
        "node messaging is suspended"
    );
    db.execute(
        "INSERT INTO presence_reply_batches(peer,deferred,revision) VALUES(?1,?2,?3)
         ON CONFLICT(peer) DO UPDATE SET deferred=excluded.deferred,revision=excluded.revision",
        params![
            peer,
            challenge.to_string(),
            session.state.checkpoint().revision
        ],
    )?;
    let outstanding: usize = db.query_row(
        "SELECT outstanding FROM ready_presence_replies WHERE peer=?1",
        [peer],
        |r| r.get(0),
    )?;
    if outstanding < BATCH_WINDOW {
        respond(session, peer, challenge, outstanding)?;
    }
    Ok(())
}

pub(super) fn flush(session: &StoreSession<'_>) -> Result<bool> {
    let mut query = session.db.prepare_cached(
        "SELECT peer,deferred,revision,peer_key,outstanding FROM ready_presence_replies r WHERE deferred IS NOT NULL AND outstanding<?1
         AND NOT EXISTS(SELECT 1 FROM current_data_link_incidents i WHERE i.peer=r.peer)
         AND NOT EXISTS(SELECT 1 FROM pending_mesh_repairs m WHERE m.peer=r.peer) ORDER BY peer",
    )?;
    let ready = query
        .query_map([BATCH_WINDOW], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u64>(2)?,
                r.get::<_, PublicKey>(3)?,
                r.get::<_, usize>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut sent = 0;
    for (peer, nonce, revision, key, outstanding) in ready {
        // A probe accepted before suspension cannot produce a newly stamped
        // reply after resume. Link replacement clears the deferred nonce.
        if session
            .chat_floor(session.identity.node.id(), &peer)
            .is_some_and(|floor| floor <= revision)
            && network::active_peer(&session.state, &peer, &key, session.timestamp).is_ok()
        {
            let challenge = Uuid::parse_str(&nonce)?;
            validate(challenge)?;
            sent += usize::from(respond(session, &peer, challenge, outstanding)?);
            if sent == BATCH {
                break;
            }
        } else {
            session.db.execute(
                "UPDATE presence_reply_batches SET deferred=NULL,revision=NULL WHERE peer=?1",
                [&peer],
            )?;
        }
    }
    Ok(sent != 0)
}

// A compatibility batch can hit the shared control quota partway through.
// Leave only the nonce pending so the ordered receive cursor and other peers
// can still progress, including peers needing just one negotiated reply.
fn respond(
    session: &StoreSession<'_>,
    peer: &str,
    challenge: Uuid,
    outstanding: usize,
) -> Result<bool> {
    session.db.execute_batch("SAVEPOINT presence_reply_batch")?;
    match queue_batch(session, peer, challenge) {
        Ok(queued) => {
            session.db.execute("UPDATE presence_reply_batches SET batches=?2,deferred=NULL,revision=NULL WHERE peer=?1",
                params![peer,outstanding + usize::from(queued)])?;
            session.db.execute_batch("RELEASE presence_reply_batch")?;
            Ok(queued)
        }
        Err(error) => {
            session
                .db
                .execute_batch("ROLLBACK TO presence_reply_batch; RELEASE presence_reply_batch")?;
            if error.is::<network::retention::QueueFull>() {
                Ok(false)
            } else {
                Err(error)
            }
        }
    }
}

fn queue_batch(session: &StoreSession<'_>, peer: &str, challenge: Uuid) -> Result<bool> {
    let mut queued = false;
    let mut queue = |nonce| -> Result<()> {
        let id = event_id(peer, nonce, true);
        session.queue(
            peer,
            id,
            Event::Presence {
                challenge: nonce,
                reply: true,
            },
            None,
        )?;
        // A retry ID may already be in network_sent. Track only actual rows.
        queued |= session.db.execute(
            "INSERT OR IGNORE INTO presence_reply_events(id,peer)
             SELECT id,peer FROM network_events WHERE id=?1 AND peer=?2",
            params![id.to_string(), peer],
        )? != 0;
        Ok(())
    };
    if session.wire_version(peer)? == crate::messages::wire::CURRENT_CAPABILITY {
        queue(wire::acknowledgement(
            challenge,
            crate::messages::wire::CURRENT_CAPABILITY,
        ))?;
    } else {
        for &version in crate::messages::wire::NEGOTIATED.iter().rev() {
            queue(wire::acknowledgement(challenge, version))?;
        }
        queue(activity::acknowledgement(challenge))?;
        queue(challenge)?;
    }
    Ok(queued)
}
