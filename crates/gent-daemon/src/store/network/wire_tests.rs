use super::*;

fn queued_bytes(pair: &Pair, id: &str) -> Vec<u8> {
    pair.stores[0]
        .db
        .query_row(
            "SELECT body FROM network_events WHERE json_extract(body,'$.event.message.id')=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
}

fn queued(pair: &Pair, id: &str) -> Value {
    serde_json::from_slice(&queued_bytes(pair, id)).unwrap()
}

fn negotiate_and_confirm(pair: &mut Pair) -> Result<()> {
    super::directory_push_tests::negotiate(pair);
    // A subsequent probe can start its reply batch once the reader has
    // confirmed delivery of the first batch on that direction.
    for from in 0..2 {
        let group: Vec<u8> =
            pair.stores[from]
                .db
                .query_row("SELECT outgoing FROM network_links", [], |r| r.get(0))?;
        let receipt = pair.stores[1 - from].transport_receipt(&group, false)?;
        pair.stores[from].transport_confirm(&group, false, Some(&receipt))?;
    }
    Ok(())
}

#[tokio::test]
async fn compression_follows_the_queued_peer_version_and_reduces_mls_ciphertext() {
    let mut pair = Pair::new().await;
    super::directory_push_tests::negotiate(&mut pair);
    let group = pair.group();
    let file = FilePart {
        name: "notes.txt".into(),
        media_type: "text/plain".into(),
        data_base64: STANDARD.encode(b"notes from the conversation\n".repeat(1024)),
    };
    let mut sizes = Vec::new();
    for (version, later_version) in [(5, 6), (6, 5)] {
        pair.stores[0]
            .db
            .execute("UPDATE wire_peers SET version=?1", [version])
            .unwrap();
        let sent = pair.send(vec![file.clone()]).unwrap();
        let id = sent["message_id"].as_str().unwrap();
        assert_eq!(queued(&pair, id)["version"], version);
        pair.stores[0]
            .db
            .execute("UPDATE wire_peers SET version=?1", [later_version])
            .unwrap();
        pair.reopen(0);
        let next = pair.stores[1].data_next(&group).unwrap();
        pair.stores[0].data_prepare(&group).unwrap();
        let packet = pair.stores[0].data_outgoing(&group, next).unwrap().unwrap();
        sizes.push(packet.ciphertext().len());
        pair.stores[1].data_receive(&packet).unwrap();
        let inbox = pair.agent(1, AgentOp::Inbox).unwrap();
        assert!(
            inbox
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == id && m["files"][0] == json!(file))
        );
        pair.pump();
    }
    assert!(sizes[1] < sizes[0] / 8, "V5/V6 ciphertext sizes {sizes:?}");
}

#[tokio::test]
async fn connected_v4_peers_upgrade_without_old_envelopes_overwriting_capabilities() {
    let mut pair = Pair::new().await;
    negotiate_and_confirm(&mut pair).unwrap();
    for store in &pair.stores {
        store
            .db
            .execute("UPDATE wire_peers SET version=4", [])
            .unwrap();
        store
            .db
            .execute(
                "UPDATE node_presence SET challenge=NULL,issued_at=NULL,next_probe_at=0",
                [],
            )
            .unwrap();
    }
    for store in &mut pair.stores {
        store.presence_tick().unwrap();
    }
    pair.pump();
    for store in &pair.stores {
        assert_eq!(
            store
                .db
                .query_row("SELECT version FROM wire_peers", [], |r| r.get::<_, u8>(0))
                .unwrap(),
            crate::messages::wire::CURRENT_CAPABILITY
        );
    }
    let sent = pair.send(vec![]).unwrap();
    assert_eq!(
        queued(&pair, sent["message_id"].as_str().unwrap())["version"],
        crate::messages::wire::MESSAGE_DATES_VERSION
    );
    pair.pump();
    pair.reopen(0);
    pair.reopen(1);
    let sent = pair.send(vec![]).unwrap();
    assert_eq!(
        queued(&pair, sent["message_id"].as_str().unwrap())["version"],
        crate::messages::wire::MESSAGE_DATES_VERSION
    );
}

#[tokio::test]
async fn delayed_versioned_presence_reply_syncs_directory_without_refreshing_capability()
-> Result<()> {
    let mut pair = Pair::new().await;
    negotiate_and_confirm(&mut pair)?;
    let peer = pair.stores[1].local_node_id().to_owned();
    let requester = pair.stores[0].local_node_id().to_owned();
    let incoming: Vec<u8> = pair.stores[1].db.query_row(
        "SELECT outgoing FROM network_links WHERE peer=?1",
        [&requester],
        |r| r.get(0),
    )?;
    let evidence = |store: &Store| {
        store.db.query_row(
            "SELECT w.version,w.confirmed_at,p.verified_at,p.challenge FROM wire_peers w
             JOIN node_presence p USING(peer) WHERE w.peer=?1",
            [&peer],
            |r| {
                Ok((
                    r.get::<_, u8>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
    };
    let (version, confirmed, seen, _) = evidence(&pair.stores[0])?;
    assert_eq!(version, messages::wire::CURRENT_CAPABILITY);
    for store in &pair.stores {
        store
            .db
            .execute("UPDATE request_clock SET floor=floor+31", [])?;
    }
    pair.owner(0, OwnerOp::RefreshNodes)?;
    let old = evidence(&pair.stores[0])?.3.unwrap();
    let outgoing = pair.group();
    let next = pair.stores[1].data_next(&outgoing)?;
    pair.stores[0].data_prepare(&outgoing)?;
    let request = pair.stores[0].data_outgoing(&outgoing, next)?.unwrap();
    pair.stores[1].data_receive(&request)?;
    let receipt = pair.stores[1].transport_receipt(&outgoing, false)?;
    assert_eq!(receipt.sequence(), request.sequence());
    pair.stores[0].transport_confirm(&outgoing, false, Some(&receipt))?;

    // Hold the actual ordered reply, including its authenticated directory snapshot.
    let responder = &pair.stores[1];
    let reply_id = queue::next_id(&responder.db, &requester)?.unwrap();
    let body: Vec<u8> = responder.db.query_row(
        "SELECT body FROM network_events WHERE id=?1",
        [reply_id],
        |r| r.get(0),
    )?;
    let reply: Record = serde_json::from_slice(&body)?;
    assert_eq!(reply.version, messages::wire::MESSAGE_DATES_VERSION);
    assert!(reply.directory.is_some());
    assert!(
        matches!(reply.event, Event::Presence { challenge, reply: true }
        if challenge == wire::acknowledgement(Uuid::parse_str(&old)?, version))
    );
    let next = pair.stores[0].data_next(&incoming)?;
    pair.stores[1].data_prepare(&incoming)?;
    let delayed = pair.stores[1].data_outgoing(&incoming, next)?.unwrap();

    for store in &pair.stores {
        store
            .db
            .execute("UPDATE request_clock SET floor=floor+121", [])?;
    }
    assert!(pair.stores[0].presence_tick()?);
    let current = evidence(&pair.stores[0])?.3.unwrap();
    assert_ne!(current, old);
    pair.stores[0].data_receive(&delayed)?;
    assert_eq!(
        evidence(&pair.stores[0])?,
        (version, confirmed, seen, Some(current))
    );
    let directory_verified: i64 = pair.stores[0].db.query_row(
        "SELECT verified_at FROM directory_push WHERE peer=?1",
        [&peer],
        |r| r.get(0),
    )?;
    assert!(directory_verified >= confirmed + 120);

    let receipt = pair.stores[0].transport_receipt(&incoming, false)?;
    assert_eq!(receipt.sequence(), delayed.sequence());
    pair.stores[1].transport_confirm(&incoming, false, Some(&receipt))?;
    pair.pump();
    let (negotiated, new_confirmation, new_seen, pending) = evidence(&pair.stores[0])?;
    assert_eq!(negotiated, version);
    assert!(new_confirmation >= directory_verified && new_seen >= directory_verified);
    assert!(pending.is_none());
    Ok(())
}

#[tokio::test]
async fn lower_wire_records_neither_replace_nor_refresh_a_fresh_higher_capability() {
    let mut pair = Pair::new().await;
    super::directory_push_tests::negotiate(&mut pair);
    let store = &pair.stores[0];
    let peer = pair.stores[1].identity.node.id();
    let saved: i64 = store
        .db
        .query_row("SELECT confirmed_at FROM wire_peers", [], |r| r.get(0))
        .unwrap();
    for elapsed in [30, 60, 89, 91] {
        let tx = store.db.unchecked_transaction().unwrap();
        let mut session = store.network_session(&tx, store.identity.state(&tx).unwrap());
        session.timestamp = saved + elapsed;
        session.confirm_wire_version(peer, 4).unwrap();
        let expected = if elapsed <= 90 {
            crate::messages::wire::CURRENT_CAPABILITY
        } else {
            4
        };
        assert_eq!(session.wire_version(peer).unwrap(), expected);
        let confirmed: i64 = tx
            .query_row("SELECT confirmed_at FROM wire_peers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            confirmed,
            if elapsed <= 90 {
                saved
            } else {
                saved + elapsed
            }
        );
        tx.commit().unwrap();
    }
}

#[tokio::test]
async fn negotiated_codecs_preserve_old_queue_new_messages_files_and_restarts() {
    let mut pair = Pair::new().await;
    let old = pair.send(vec![]).unwrap();
    let old_id = old["message_id"].as_str().unwrap();
    assert_eq!(queued(&pair, old_id)["version"], 1);
    let old_bytes = queued_bytes(&pair, old_id);
    pair.reopen(0);
    pair.reopen(1);
    assert_eq!(queued_bytes(&pair, old_id), old_bytes);
    for store in &mut pair.stores {
        store.presence_tick().unwrap();
    }
    pair.pump();
    for store in &pair.stores {
        assert_eq!(
            store
                .db
                .query_row("SELECT version FROM wire_peers", [], |r| r.get::<_, u8>(0))
                .unwrap(),
            crate::messages::wire::CURRENT_CAPABILITY
        );
    }
    let file = FilePart {
        name: "agent notes.txt".into(),
        media_type: "text/plain".into(),
        data_base64: "YWdlbnQ=".into(),
    };
    let new = pair.send(vec![file.clone()]).unwrap();
    let id = new["message_id"].as_str().unwrap();
    let wire = queued(&pair, id);
    assert_eq!(
        wire["version"],
        crate::messages::wire::MESSAGE_DATES_VERSION
    );
    assert_eq!(wire["event"]["sender_chat"]["chat_id"], pair.agents[0]);
    assert_eq!(
        wire["event"]["message"]["recipient_chat_id"],
        pair.agents[1]
    );
    assert!(wire["event"].get("sender").is_none());
    let new_bytes = queued_bytes(&pair, id);
    pair.reopen(0);
    pair.reopen(1);
    assert_eq!(queued_bytes(&pair, id), new_bytes);
    pair.pump();
    let inbox = pair.agent(1, AgentOp::Inbox).unwrap();
    assert!(inbox.as_array().unwrap().iter().any(|m| m["id"] == old_id));
    let received = inbox
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == id)
        .unwrap();
    assert_eq!(received["files"][0], json!(file));
}
