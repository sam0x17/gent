//! Runs in the paired native-store fixture.
use super::*;

fn outgoing(store: &Store) -> Result<Vec<u8>> {
    Ok(store
        .db
        .query_row("SELECT outgoing FROM network_links", [], |r| r.get(0))?)
}

fn queued(store: &Store) -> Result<Vec<String>> {
    Ok(store
        .db
        .prepare(
            "SELECT json_extract(CAST(e.body AS TEXT),'$.event.challenge')
        FROM presence_reply_events r JOIN network_events e USING(id) ORDER BY e.rowid",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn deferred(store: &Store) -> Result<Option<String>> {
    Ok(store
        .db
        .query_row("SELECT deferred FROM presence_reply_batches", [], |r| {
            r.get(0)
        })?)
}

// Model a peer which keeps its forward path healthy and chooses a fresh nonce
// on each probe. Only the forward stream gets its signed receipt here.
fn probe(pair: &mut Pair) -> Result<Uuid> {
    let nonce = Uuid::new_v4();
    let peer = pair.stores[0].local_node_id().to_owned();
    let writer = &pair.stores[1];
    let tx = writer.db.unchecked_transaction()?;
    writer
        .network_session(&tx, writer.identity.state(&tx)?)
        .queue(
            &peer,
            Uuid::new_v4(),
            Event::Presence {
                challenge: nonce,
                reply: false,
            },
            None,
        )?;
    tx.commit()?;
    let group = outgoing(writer)?;
    pair.stores[1].data_prepare(&group)?;
    let next = pair.stores[0].data_next(&group)?;
    let packet = pair.stores[1].data_outgoing(&group, next)?.unwrap();
    pair.stores[0].data_receive(&packet)?;
    let ack = pair.stores[0].transport_receipt(&group, false)?;
    pair.stores[1].transport_confirm(&group, false, Some(&ack))?;
    Ok(nonce)
}

#[tokio::test]
async fn asymmetric_probes_bound_reply_batches_until_signed_drain_then_answer_the_latest()
-> Result<()> {
    let mut pair = Pair::new().await;
    let group = pair.group();
    let first = probe(&mut pair)?;
    let batch = queued(&pair.stores[0])?;
    assert_eq!(batch.len(), crate::messages::wire::NEGOTIATED.len() + 2);
    assert_eq!(batch.last(), Some(&first.to_string()));
    for _ in 1..4 {
        probe(&mut pair)?;
    }
    let window = queued(&pair.stores[0])?;
    assert_eq!(window.len(), 4 * batch.len());
    pair.send(vec![])?;
    for _ in 0..5 {
        let nonce = probe(&mut pair)?;
        assert_eq!(queued(&pair.stores[0])?, window);
        assert_eq!(deferred(&pair.stores[0])?, Some(nonce.to_string()));
    }
    for _ in &window {
        pair.stores[0].data_prepare(&group)?;
    }
    assert!(queued(&pair.stores[0])?.is_empty());
    let through: u64 =
        pair.stores[0]
            .db
            .query_row("SELECT through FROM presence_reply_batches", [], |r| {
                r.get(0)
            })?;
    // A later unrelated message can remain unconfirmed without holding the slot.
    pair.stores[0].data_prepare(&group)?;
    assert!(pair.stores[0].data_outgoing(&group, through + 1)?.is_some());
    pair.reopen(0);
    let latest = probe(&mut pair)?;
    assert_eq!(deferred(&pair.stores[0])?, Some(latest.to_string()));
    assert!(queued(&pair.stores[0])?.is_empty());
    loop {
        let next = pair.stores[1].data_next(&group)?;
        if next == through {
            break;
        }
        let packet = pair.stores[0].data_outgoing(&group, next)?.unwrap();
        pair.stores[1].data_receive(&packet)?;
    }
    let partial = pair.stores[1].transport_receipt(&group, false)?;
    pair.stores[0].transport_confirm(&group, false, Some(&partial))?;
    pair.stores[0].presence_tick()?;
    assert!(queued(&pair.stores[0])?.is_empty());
    let last = pair.stores[0].data_outgoing(&group, through)?.unwrap();
    pair.stores[1].data_receive(&last)?;
    let full = pair.stores[1].transport_receipt(&group, false)?;
    pair.stores[0].transport_confirm(&group, false, Some(&full))?;
    assert!(pair.stores[0].presence_tick()?);
    let fresh = queued(&pair.stores[0])?;
    assert_eq!(fresh.len(), batch.len());
    assert_eq!(fresh.last(), Some(&latest.to_string()));
    assert_eq!(deferred(&pair.stores[0])?, None);
    assert!(pair.stores[0].data_outgoing(&group, through + 1)?.is_some());
    Ok(())
}

#[tokio::test]
async fn upgrade_adopts_queued_and_sealed_replies_and_cutover_forgets_the_old_nonce() -> Result<()>
{
    let mut pair = Pair::new().await;
    let group = pair.group();
    probe(&mut pair)?;
    pair.stores[0].data_prepare(&group)?;
    let queued_before = queued(&pair.stores[0])?;
    assert!(!queued_before.is_empty());
    // Reopen the old schema with both sealed ciphertext and enqueued responses.
    pair.stores[0].db.execute_batch(
        "DROP TRIGGER presence_reply_sealed; DROP TRIGGER presence_reply_cutover;
         DROP VIEW ready_presence_replies; DROP TABLE presence_reply_events; DROP TABLE presence_reply_batches;")?;
    pair.reopen(0);
    assert_eq!(queued(&pair.stores[0])?, queued_before);
    let deferred_nonce = probe(&mut pair)?;
    assert_eq!(deferred(&pair.stores[0])?, Some(deferred_nonce.to_string()));
    for _ in &queued_before {
        pair.stores[0].data_prepare(&group)?;
    }
    assert!(queued(&pair.stores[0])?.is_empty());
    // Even if a receipt for the old group arrives, it cannot release its
    // deferred challenge on the replacement pair. A new probe starts normally.
    pair.stores[0]
        .db
        .execute("UPDATE network_links SET incoming=x'ab'", [])?;
    assert_eq!(deferred(&pair.stores[0])?, None);
    let original = outgoing(&pair.stores[1])?;
    pair.stores[0]
        .db
        .execute("UPDATE network_links SET incoming=?1", [&original])?;
    let new = probe(&mut pair)?;
    assert_eq!(queued(&pair.stores[0])?.last(), Some(&new.to_string()));
    Ok(())
}

#[tokio::test]
async fn a_stalled_return_stream_leaves_another_peers_reply_independent() -> Result<()> {
    let mut pair = Pair::new().await;
    for _ in 0..4 {
        probe(&mut pair)?;
    }
    let waiting = probe(&mut pair)?;
    let stalled = pair.stores[1].local_node_id().to_owned();

    let home = tempfile::tempdir()?;
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700))?;
    let credential = config::read_private(&pair.homes[0].path().join("owner.key"))?;
    let cluster = pair.stores[0].config.cluster.id.clone();
    pairing::join(
        home.path(),
        pairing::Options {
            replace_node: None,
            cluster: &cluster,
            name: "healthy",
            relay_endpoint: None,
        },
        &mut OwnerPeer(&mut pair.stores[0], credential),
    )
    .await?;
    let mut healthy = Store::open(home.path())?;
    crate::entitlements::grant_test(home.path(), &healthy.config);

    // Issue a normal fresh probe, return its ordered packet and signed proof
    // while withholding every return packet to the stalled peer.
    assert!(healthy.presence_tick()?);
    let group = outgoing(&healthy)?;
    let responder = &mut pair.stores[0];
    loop {
        healthy.data_prepare(&group)?;
        let next = responder.data_next(&group)?;
        let Some(packet) = healthy.data_outgoing(&group, next)? else {
            break;
        };
        responder.data_receive(&packet)?;
    }
    let reverse: Vec<u8> = responder.db.query_row(
        "SELECT outgoing FROM network_links WHERE peer=?1",
        [healthy.local_node_id()],
        |r| r.get(0),
    )?;
    loop {
        responder.data_prepare(&reverse)?;
        let next = healthy.data_next(&reverse)?;
        let Some(packet) = responder.data_outgoing(&reverse, next)? else {
            break;
        };
        healthy.data_receive(&packet)?;
    }
    let ack = healthy.transport_receipt(&reverse, false)?;
    responder.transport_confirm(&reverse, false, Some(&ack))?;
    let verified: bool = healthy.db.query_row(
        "SELECT verified_at IS NOT NULL FROM node_presence WHERE peer=?1",
        [responder.local_node_id()],
        |r| r.get(0),
    )?;
    assert!(verified);
    let still_waiting: String = responder.db.query_row(
        "SELECT deferred FROM presence_reply_batches WHERE peer=?1",
        [&stalled],
        |r| r.get(0),
    )?;
    assert_eq!(still_waiting, waiting.to_string());
    Ok(())
}

#[tokio::test]
async fn partial_capacity_defers_the_whole_compatibility_batch_and_commits_the_probe() -> Result<()>
{
    let mut pair = Pair::new().await;
    pair.stores[0].db.execute_batch(
        "WITH RECURSIVE slots(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM slots WHERE i<16383)
         INSERT INTO network_events(id,peer,body,traffic) SELECT 'fixture-'||i,'fixture',x'7b7d','control' FROM slots;")?;
    let nonce = probe(&mut pair)?;
    assert_eq!(deferred(&pair.stores[0])?, Some(nonce.to_string()));
    assert!(queued(&pair.stores[0])?.is_empty());
    assert_eq!(
        pair.stores[0]
            .db
            .execute("DELETE FROM network_events WHERE peer='fixture'", [])?,
        16383
    );
    assert!(pair.stores[0].presence_tick()?);
    let replies = queued(&pair.stores[0])?;
    assert_eq!(replies.len(), crate::messages::wire::NEGOTIATED.len() + 2);
    assert_eq!(replies.last(), Some(&nonce.to_string()));
    Ok(())
}
