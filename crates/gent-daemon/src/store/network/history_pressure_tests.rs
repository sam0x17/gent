//! Drive real send, receipt and maintenance paths against full disposable stores.
use super::*;
use uuid::{NoContext, Timestamp};

fn request(at: i64) -> String {
    Uuid::new_v7(Timestamp::from_unix(NoContext, at as u64, 0)).to_string()
}

fn fill(pair: &Pair, node: usize, count: u64) -> Result<()> {
    let tx = pair.stores[node].db.unchecked_transaction()?;
    tx.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
         INSERT INTO exchanges SELECT 'live-'||i,?2,?3,?4,1 FROM n",
        params![
            count,
            pair.agents[0],
            pair.agents[1],
            now() + EXCHANGE_TTL_SECONDS
        ],
    )?;
    tx.execute(
        "INSERT INTO messages SELECT id,a,b,id,'fixture',json_object('exchange_id',id),1
         FROM exchanges WHERE id LIKE 'live-%'",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

fn expired(pair: &Pair, node: usize, id: &str, at: i64, ids: &[String]) -> Result<()> {
    let db = &pair.stores[node].db;
    db.execute(
        "INSERT INTO exchanges VALUES(?1,?2,?3,?4,?5)",
        params![
            id,
            pair.agents[0],
            pair.agents[1],
            at + EXCHANGE_TTL_SECONDS,
            ids.len()
        ],
    )?;
    for (i, req) in ids.iter().enumerate() {
        let message = Message {
            id: if i == 0 {
                id.into()
            } else {
                format!("{id}-{i}")
            },
            exchange_id: id.into(),
            sender: pair.agents[0].clone(),
            recipient: pair.agents[1].clone(),
            text: "é".into(),
            files: vec![],
            attachments: vec![],
            reply_to: (i > 0).then(|| id.to_owned()),
            created_at: at,
            expires_at: at + EXCHANGE_TTL_SECONDS,
            acknowledged: false,
            relay: None,
        };
        db.execute(
            "INSERT INTO messages VALUES(?1,?2,?3,?4,'fixture',?5,1)",
            params![
                message.id,
                message.sender,
                message.recipient,
                req,
                serde_json::to_string(&message)?
            ],
        )?;
    }
    Ok(())
}

fn retained(pair: &Pair, node: usize, id: &str) -> bool {
    pair.stores[node]
        .db
        .prepare("SELECT 1 FROM messages WHERE id=?1")
        .unwrap()
        .exists([id])
        .unwrap()
}

#[tokio::test]
async fn full_history_evicts_the_cold_exchange_on_both_nodes() -> Result<()> {
    let mut pair = Pair::new().await;
    let old = now() - 4 * EXCHANGE_TTL_SECONDS;
    for node in 0..2 {
        fill(&pair, node, history::MAX_MESSAGES - 3)?;
        expired(&pair, node, "hot", old, &[request(old)])?;
        expired(
            &pair,
            node,
            "cold",
            old + 1,
            &[request(old + 1), request(old + 2)],
        )?;
        let status = pair.agent(
            node,
            AgentOp::MessageStatus {
                message_id: "hot".into(),
            },
        )?;
        assert_eq!(status["state"], "expired");
        assert_eq!(
            pair.owner(node, OwnerOp::HistoryClean { dry_run: true })?["messages_removed"],
            0
        );
        pair.reopen(node);
    }
    let id = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    pair.pump();
    for node in 0..2 {
        assert!(retained(&pair, node, "hot") && retained(&pair, node, &id));
        assert!(!retained(&pair, node, "cold") && !retained(&pair, node, "cold-1"));
        let report = pair.owner(node, OwnerOp::HistoryStatus)?;
        assert_eq!(report["messages"], 16_383);
        assert_eq!(report["automatic_lru"]["messages_retired"], 2);
    }
    pair.agent(
        1,
        AgentOp::Ack {
            message_id: id.clone(),
        },
    )?;
    pair.pump();
    assert_eq!(
        pair.agent(0, AgentOp::MessageStatus { message_id: id })?["state"],
        "delivered"
    );
    Ok(())
}

#[tokio::test]
async fn maintenance_protects_reply_ids_and_legacy_grace() -> Result<()> {
    let mut pair = Pair::new().await;
    let old = now() - 3 * EXCHANGE_TTL_SECONDS;
    fill(&pair, 0, history::MAX_MESSAGES - 3)?;
    expired(
        &pair,
        0,
        "recent",
        now() - EXCHANGE_TTL_SECONDS - 100,
        &[request(old), request(now() - 200)],
    )?;
    expired(&pair, 0, "legacy", old, &[Uuid::new_v4().to_string()])?;
    assert!(
        pair.send(vec![])
            .unwrap_err()
            .to_string()
            .contains("protected exchanges")
    );
    assert_eq!(
        pair.owner(0, OwnerOp::HistoryStatus)?["exchanges"],
        history::MAX_MESSAGES - 1
    );
    pair.stores[0]
        .db
        .execute("UPDATE request_clock SET legacy_until=0", [])?;
    pair.stores[0].clean_history()?;
    assert!(!retained(&pair, 0, "legacy"));
    assert!(retained(&pair, 0, "recent") && retained(&pair, 0, "recent-1"));
    pair.send(vec![])?;
    Ok(())
}

#[tokio::test]
async fn full_live_history_refuses_once_and_keeps_the_stream_moving() -> Result<()> {
    let mut pair = Pair::new().await;
    fill(&pair, 1, history::MAX_MESSAGES)?;
    let id = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let body: Vec<u8> = pair.stores[0].db.query_row(
        "SELECT body FROM network_events WHERE subject=?1",
        [&id],
        |r| r.get(0),
    )?;
    pair.pump();
    assert!(!retained(&pair, 1, &id));
    assert_eq!(
        pair.agent(
            0,
            AgentOp::MessageStatus {
                message_id: id.clone()
            }
        )?["state"],
        "revoked"
    );
    let report = pair.owner(1, OwnerOp::HistoryStatus)?;
    assert_eq!(report["automatic_lru"]["incoming_rejected"], 1);
    assert_eq!(report["exchanges"], history::MAX_MESSAGES);
    let store = &pair.stores[1];
    let tx = store.db.unchecked_transaction()?;
    tx.execute("DELETE FROM messages WHERE id='live-1'", [])?;
    tx.execute("DELETE FROM exchanges WHERE id='live-1'", [])?;
    let record: Record = serde_json::from_slice(&body)?;
    store
        .network_session(&tx, store.identity.state(&tx)?)
        .import_event(pair.stores[0].identity.node.id(), record.event)?;
    tx.commit()?;
    assert!(!retained(&pair, 1, &id));
    let fresh = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    pair.pump();
    assert!(retained(&pair, 1, &fresh));
    Ok(())
}

#[tokio::test]
async fn byte_pressure_uses_exact_utf8_sizes_and_rolls_back_atomically() -> Result<()> {
    let pair = Pair::new().await;
    let old = now() - 3 * EXCHANGE_TTL_SECONDS;
    for i in 0..12 {
        expired(&pair, 0, &format!("old-{i}"), old + i, &[request(old + i)])?;
    }
    let db = &pair.stores[0].db;
    let tx = db.unchecked_transaction()?;
    let used: usize = tx.query_row(
        "SELECT SUM(length(CAST(payload AS BLOB))) FROM messages",
        [],
        |r| r.get(0),
    )?;
    let max = history::MAX_MESSAGE_BYTES as usize;
    assert!(!history::make_room(&tx, now(), usize::MAX)?);
    assert!(history::make_room(&tx, now(), max - used)?);
    assert!(retained(&pair, 0, "old-0"));
    assert!(history::make_room(&tx, now(), max - used + 1)?);
    assert!(!retained(&pair, 0, "old-0") && retained(&pair, 0, "old-1"));
    assert!(history::make_room(&tx, now(), max)?);
    assert_eq!(
        tx.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, u64>(0))?,
        0
    );
    tx.rollback()?;
    assert!(retained(&pair, 0, "old-0"));
    Ok(())
}

#[tokio::test]
async fn early_cleanup_preserves_transfers_and_partial_transport_cursors() -> Result<()> {
    let pair = Pair::new().await;
    let old = now() - 3 * EXCHANGE_TTL_SECONDS;
    for id in ["transfer", "web", "queued"] {
        expired(&pair, 0, id, old, &[request(old)])?;
    }
    let db = &pair.stores[0].db;
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "INSERT INTO direct_file_transfers(message_id,direction,state,peer,binding,size_bytes,deadline)
         VALUES('transfer','send','accepted','test','{}','100',9999999999);
         INSERT INTO hosted_message_gates VALUES('web','test',1);
         INSERT INTO network_events(id,peer,body,offset,subject)
         VALUES('fragment','test',x'010203',2,'queued');")?;
    let max = history::MAX_MESSAGE_BYTES as usize;
    // A refusal cannot retire just the unpinned subset.
    assert!(!history::make_room(&tx, now(), max)?);
    assert!(retained(&pair, 0, "queued"));
    let used: usize = tx.query_row(
        "SELECT SUM(length(CAST(payload AS BLOB))) FROM messages",
        [],
        |r| r.get(0),
    )?;
    assert!(history::make_room(&tx, now(), max - used + 1)?);
    assert!(!retained(&pair, 0, "queued"));
    assert!(retained(&pair, 0, "transfer") && retained(&pair, 0, "web"));
    assert!(
        tx.prepare(
            "SELECT 1 FROM network_events WHERE id='fragment' AND cancelled=1
         AND subject IS NULL AND offset=2 AND length(body)=0"
        )?
        .exists([])?
    );
    Ok(())
}
