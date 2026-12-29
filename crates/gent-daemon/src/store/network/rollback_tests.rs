use super::*;

#[tokio::test]
async fn packet_arriving_between_empty_fetch_and_position_is_read_in_the_same_pass() -> Result<()> {
    use crate::sync::{
        Stream,
        test_http::{self, Reconciliation},
    };
    use gent_protocol::transport_batch::Batch;
    use std::sync::Mutex;

    let mut pair = Pair::new().await;
    let group = pair.group();
    let base = pair.stores[1].transport_receipt(&group, false)?;
    let next = base.sequence() + 1;
    let sent = pair.send(vec![])?;
    let [mut writer, mut reader] = pair.stores;
    writer.data_prepare(&group)?;
    let packet = writer.data_outgoing(&group, next)?.unwrap();
    let mut arrival = Batch::default();
    assert!(arrival.push(packet.encode()?)?);
    let state = |position: u64| -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&json!({
            "next": position, "checkpoint": STANDARD.encode(base.encode()?)
        }))?)
    };
    let ok = "X-Gent-Suspension: 1\r\n";
    let empty = (200, Batch::default().encode(), ok);
    let (relay, requests) = test_http::service(vec![
        // Establish the cached checkpoint on an idle mailbox.
        (200, state(next)?, ok),
        (204, vec![], ok),
        empty.clone(),
        // The writer appends after the next fetch, before the state read.
        empty.clone(),
        (200, state(next + 1)?, ok),
        (200, arrival.encode(), ok),
        (204, vec![], ok),
        // An actual gap must still back off after one recheck.
        empty.clone(),
        (
            200,
            serde_json::to_vec(&json!({"next":next+2,"checkpoint":null}))?,
            ok,
        ),
        (204, vec![], ok),
        empty,
    ])
    .await;
    reader.transport_relay = Some(relay.clone());
    let reader = Arc::new(Mutex::new(reader));
    let entry = Stream {
        group: group.clone(),
        outgoing: false,
        configuration: false,
    };
    let mut reading = Reconciliation::default();
    assert_eq!(
        reading.run(reader.clone(), &relay, entry.clone()).await?,
        None
    );
    assert_eq!(
        reading.run(reader.clone(), &relay, entry.clone()).await?,
        Some(next)
    );
    let signed = reader.lock().unwrap().transport_receipt(&group, false)?;
    assert_eq!(signed.sequence(), next);
    let error = reading
        .run(reader.clone(), &relay, entry)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("waiting for signed reader checkpoint")
    );
    let calls = requests.await?;
    assert_eq!(calls[3].0, calls[5].0);
    assert_eq!(calls[6].1, signed.encode()?);
    assert_eq!(calls[7].0, calls[10].0);
    let mut reader = reader.lock().unwrap();
    assert_eq!(reader.transport_receipt(&group, false)?, signed);
    let inbox = reader.execute(Request::Agent {
        credential: pair.keys[1].clone(),
        action: AgentOp::Inbox,
    })?;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], sent["message_id"]);
    Ok(())
}

#[tokio::test]
async fn writer_republishes_signed_reader_witness_for_a_pruned_prefix() -> Result<()> {
    use crate::sync::{
        Stream,
        test_http::{self, Reconciliation},
    };
    use gent_protocol::transport_batch::Batch;
    use std::sync::Mutex;

    let mut pair = Pair::new().await;
    let group = pair.group();
    let base = pair.stores[1].transport_receipt(&group, false)?;
    let restored_db = pair.homes[1].path().join("snapshot");
    std::fs::copy(pair.homes[1].path().join("state.sqlite3"), &restored_db)?;
    pair.send(vec![])?;
    pair.pump();
    let proof = pair.stores[1].transport_receipt(&group, false)?;
    assert!(proof.sequence() > base.sequence());
    pair.stores[0].transport_confirm(&group, false, Some(&proof))?;
    let peers = pair.stores.each_ref().map(|s| s.local_node_id().to_owned());
    drop(pair.stores);
    std::fs::copy(&restored_db, pair.homes[1].path().join("state.sqlite3"))?;
    let remote = |checkpoint: Option<Vec<u8>>| {
        serde_json::to_vec(&json!({
            "next": proof.sequence()+1, "retired_sequence": proof.sequence(),
            "checkpoint": checkpoint.map(|r| STANDARD.encode(r))
        }))
    };
    let ok = "X-Gent-Suspension: 1\r\n";
    let (relay, requests) = test_http::service(vec![
        (200, remote(None)?, ok),
        (204, vec![], ok),
        (200, Batch::default().encode(), ok),
        (200, remote(Some(base.encode()?))?, ok),
        (204, vec![], ok),
        (200, br#"{"more":false}"#.to_vec(), ok),
        (200, remote(None)?, ok),
        (200, Batch::default().encode(), ok),
        (200, remote(Some(proof.encode()?))?, ok),
    ])
    .await;
    let [writer, reader] = pair.homes.each_ref().map(|h| {
        let mut node = Store::open(h.path()).unwrap();
        node.transport_relay = Some(relay.clone());
        Arc::new(Mutex::new(node))
    });
    let entry = |outgoing| Stream {
        group: group.clone(),
        outgoing,
        configuration: false,
    };
    let mut reading = Reconciliation::default();
    let mut writing = Reconciliation::default();
    let gap = reading
        .run(reader.clone(), &relay, entry(false))
        .await
        .unwrap_err();
    assert!(
        gap.to_string()
            .contains("waiting for signed reader checkpoint")
    );
    assert!(
        reader
            .lock()
            .unwrap()
            .data_link_rollback(&peers[0])?
            .is_none()
    );
    // A healthy writer answers the stale checkpoint and suppresses an immediate
    // redundant upload even if the next relay response reports it missing.
    for _ in 0..2 {
        assert_eq!(
            writing.run(writer.clone(), &relay, entry(true)).await?,
            None
        );
        assert!(
            writer
                .lock()
                .unwrap()
                .data_link_rollback(&peers[1])?
                .is_none()
        );
    }
    let error = reading
        .run(reader.clone(), &relay, entry(false))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("ahead of local stream"));
    let incident = reader
        .lock()
        .unwrap()
        .data_link_rollback(&peers[0])?
        .unwrap();
    assert!(!incident.local_writer);
    assert_eq!(incident.local_head, base.sequence());
    assert_eq!(incident.receipt, proof);
    let calls = requests.await?;
    assert_eq!(calls.len(), 9);
    for (call, suffix, peer) in [
        (1, "checkpoint", &peers[0]),
        (4, "checkpoint", &peers[1]),
        (5, "retire", &peers[1]),
    ] {
        assert!(calls[call].0.starts_with("PUT /v3/v1/mailboxes/"));
        assert!(calls[call].0.contains(&format!("/{suffix} HTTP/1.1")));
        assert!(calls[call].0.contains(peer));
    }
    assert_eq!(calls[1].1, base.encode()?);
    assert_eq!(calls[4].1, proof.encode()?);
    assert_eq!(calls[5].1, calls[4].1);
    Ok(())
}

#[tokio::test]
async fn restored_link_requires_scoped_signed_evidence_and_fences_both_groups() -> Result<()> {
    let mut pair = Pair::new().await;
    let group = pair.group();
    let base = pair.stores[1].transport_receipt(&group, false)?;
    // The stores are quiescent between operations; their SQLite transactions
    // use DELETE journaling. Only disposable test homes are restored.
    for home in &pair.homes {
        std::fs::copy(
            home.path().join("state.sqlite3"),
            home.path().join("snapshot"),
        )?;
    }
    pair.send(vec![])?;
    pair.pump();
    let proof = pair.stores[1].transport_receipt(&group, false)?;
    assert!(proof.sequence() > base.sequence());
    let peers = pair.stores.each_ref().map(|s| s.local_node_id().to_owned());
    drop(pair.stores);
    for home in &pair.homes {
        std::fs::copy(
            home.path().join("snapshot"),
            home.path().join("state.sqlite3"),
        )?;
    }
    pair.stores = pair
        .homes
        .each_ref()
        .map(|home| Store::open(home.path()).unwrap());
    let stranger = gent_crypto::NodeIdentity::generate()?;
    let wrong_signer = stranger.sign_stream_receipt(&group, proof.sequence(), proof.digest())?;
    let wrong_group = pair.stores[1].identity.node.sign_stream_receipt(
        b"other",
        proof.sequence(),
        proof.digest(),
    )?;
    for witness in [&wrong_signer, &wrong_group] {
        assert!(
            pair.stores[0]
                .transport_confirm(&group, false, Some(witness))
                .is_err()
        );
        assert!(
            pair.stores[1]
                .check_historical_reader_receipt(&group, witness)
                .is_err()
        );
    }
    for (i, node) in pair.stores.iter().enumerate() {
        let peer_key = pair.stores[1 - i].identity.node.public_key();
        node.db.execute(
            "UPDATE network_links SET peer_key=?1",
            [stranger.public_key()],
        )?;
        let refused = if i == 0 {
            node.transport_confirm(&group, false, Some(&proof)).is_err()
        } else {
            node.check_historical_reader_receipt(&group, &proof)
                .is_err()
        };
        assert!(refused);
        node.db
            .execute("UPDATE network_links SET peer_key=?1", [peer_key])?;
    }
    // A signed receipt for a configuration stream can trigger its original
    // rejection but never produce a data-link incident.
    let configuration = pair.stores[0]
        .sync_streams()?
        .into_iter()
        .find(|s| s.configuration && s.outgoing)
        .unwrap()
        .group;
    let config_ahead =
        pair.stores[1]
            .identity
            .node
            .sign_stream_receipt(&configuration, 1_000_000, [42; 32])?;
    assert!(
        pair.stores[0]
            .transport_confirm(&configuration, true, Some(&config_ahead))
            .is_err()
    );
    pair.stores[0].transport_confirm(&group, false, Some(&base))?;
    pair.stores[1].check_historical_reader_receipt(&group, &base)?;
    let conflict =
        pair.stores[1]
            .identity
            .node
            .sign_stream_receipt(&group, base.sequence(), [42; 32])?;
    assert!(
        pair.stores[0]
            .transport_confirm(&group, false, Some(&conflict))
            .is_err()
    );
    for (i, node) in pair.stores.iter().enumerate() {
        assert!(node.data_link_rollback(&peers[1 - i])?.is_none());
    }
    for i in 0..2 {
        let outgoing = i == 0;
        let body = serde_json::to_vec(
            &json!({"next":proof.sequence()+1,"checkpoint":STANDARD.encode(proof.encode()?)}),
        )?;
        let (relay, requests) =
            crate::sync::test_http::service(vec![(200, body, "X-Gent-Suspension: 1\r\n")]).await;
        let mut node = Store::open(pair.homes[i].path())?;
        node.transport_relay = Some(relay.clone());
        let entry = crate::sync::Stream {
            group: group.clone(),
            outgoing,
            configuration: false,
        };
        assert!(
            crate::sync::test_http::Reconciliation::default()
                .run(Arc::new(std::sync::Mutex::new(node)), &relay, entry)
                .await
                .unwrap_err()
                .to_string()
                .contains("ahead")
        );
        let calls = requests.await?;
        assert_eq!(calls.len(), 1);
        assert!(calls[0].0.starts_with("GET /v3/v1/mailboxes/"));
        assert!(calls[0].0.contains("/state HTTP/1.1"));
        assert!(calls[0].0.contains(&peers[1 - i]));
    }
    for i in 0..2 {
        pair.reopen(i);
        let node = &mut pair.stores[i];
        let incident = node.data_link_rollback(&peers[1 - i])?.unwrap();
        assert_eq!(incident.local_writer, i == 0);
        assert_eq!(incident.local_head, base.sequence());
        assert_eq!(incident.local_digest, base.digest());
        assert_eq!(incident.receipt, proof);
        assert!(node.data_prepare(&incident.outgoing).is_err());
        assert!(node.data_next(&incident.incoming).is_err());
        assert!(node.sync_streams()?.iter().any(|s| s.configuration));
        assert!(node.data_streams()?.is_empty());
        // A replacement mapping cannot inherit a previous pair's fence.
        node.db.execute(
            "UPDATE network_links SET outgoing=x'ff' WHERE peer=?1",
            [&peers[1 - i]],
        )?;
        assert!(node.data_link_rollback(&peers[1 - i])?.is_none());
        assert_eq!(
            node.db
                .query_row("SELECT COUNT(*) FROM data_link_incidents", [], |r| r
                    .get::<_, usize>(0))?,
            1
        );
    }
    Ok(())
}
