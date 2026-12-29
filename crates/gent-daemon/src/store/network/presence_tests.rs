use super::*;

#[tokio::test]
async fn full_activity_history_still_allows_a_fresh_proof_and_message_delivery() -> Result<()> {
    let mut pair = Pair::new().await;
    super::directory_push_tests::negotiate(&mut pair);
    for node in 0..2 {
        advance(&pair, node, 300);
        pair.stores[node].db.execute_batch(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<131072)
             INSERT INTO network_sent(id,traffic,retire_after)
             SELECT 'metadata-'||x,'control',9223372036854775807 FROM n;",
        )?;
    }
    let message = pair.send(vec![])?;
    assert_eq!(remote(&mut pair, 0)["wire_version"], 1);
    assert!(pair.stores[0].presence_tick()?);
    pair.pump();
    assert_eq!(
        remote(&mut pair, 0)["wire_version"],
        crate::messages::wire::CURRENT_CAPABILITY
    );
    let inbox = pair.agent(1, AgentOp::Inbox)?;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], message["message_id"]);
    pair.agent(
        1,
        AgentOp::Ack {
            message_id: message["message_id"].as_str().unwrap().to_owned(),
        },
    )?;
    pair.pump();
    assert_eq!(
        pair.agent(
            0,
            AgentOp::MessageStatus {
                message_id: message["message_id"].as_str().unwrap().to_owned(),
            }
        )?["state"],
        "delivered"
    );
    for node in &pair.stores {
        assert_eq!(
            node.db.query_row(
                "SELECT COUNT(*) FROM network_sent WHERE id LIKE 'metadata-%'",
                [],
                |r| r.get::<_, usize>(0)
            )?,
            131072
        );
    }
    Ok(())
}

#[tokio::test]
async fn idle_peers_stay_quiet_and_real_changes_request_fresh_proofs() {
    let mut pair = Pair::new().await;
    super::directory_push_tests::negotiate(&mut pair);
    advance(&pair, 0, 300);
    assert!(!pair.stores[0].presence_tick().unwrap());
    assert_eq!(
        remote(&mut pair, 0)["presence"]["reason"],
        "awaiting_fresh_round_trip"
    );
    assert_eq!(count(&pair, 0, "network_events"), 0);
    pair.send(vec![]).unwrap();
    assert!(pair.stores[0].presence_tick().unwrap());
    let first = challenge(&pair, 0);
    owner(&mut pair, 0, OwnerOp::RefreshNodes).unwrap();
    assert_eq!(challenge(&pair, 0), first);
}

#[tokio::test]
async fn negotiated_peers_reply_once_and_expired_capabilities_restore_compatibility() {
    let mut pair = Pair::new().await;
    pair.stores[0].presence_tick().unwrap();
    let first = challenge(&pair, 0);
    reply(
        &pair,
        0,
        wire::acknowledgement(first, crate::messages::wire::CURRENT_CAPABILITY),
    )
    .unwrap();
    let peer = pair.stores[1].identity.node.id().to_owned();
    let request = |pair: &Pair, nonce: Uuid| {
        let store = &pair.stores[0];
        let tx = store.db.unchecked_transaction().unwrap();
        store
            .network_session(&tx, store.identity.state(&tx).unwrap())
            .import_event(
                &peer,
                Event::Presence {
                    challenge: nonce,
                    reply: false,
                },
            )
            .unwrap();
        tx.commit().unwrap();
    };
    let queued = |pair: &Pair| {
        pair.stores[0].db.query_row(
        "SELECT COUNT(*) FROM network_events WHERE json_extract(CAST(body AS TEXT),'$.event.kind')='presence' AND json_extract(CAST(body AS TEXT),'$.event.reply')=1", [], |r|r.get::<_,usize>(0)).unwrap()
    };
    let before = queued(&pair);
    request(&pair, Uuid::new_v4());
    assert_eq!(queued(&pair) - before, 1);
    drain_one_way_and_confirm(&mut pair, 0).unwrap();
    advance(&pair, 0, 91);
    let before = queued(&pair);
    request(&pair, Uuid::new_v4());
    assert_eq!(
        queued(&pair) - before,
        crate::messages::wire::NEGOTIATED.len() + 2
    );
}

#[tokio::test]
async fn wire_capabilities_require_fresh_matching_proofs() {
    let mut pair = Pair::new().await;
    pair.stores[0].presence_tick().unwrap();
    let first = challenge(&pair, 0);
    reply(&pair, 0, wire::acknowledgement(Uuid::new_v4(), 2)).unwrap();
    assert_eq!(count(&pair, 0, "wire_peers"), 0);
    reply(
        &pair,
        0,
        wire::acknowledgement(first, crate::messages::wire::CURRENT_CAPABILITY + 1),
    )
    .unwrap();
    assert_eq!(count(&pair, 0, "wire_peers"), 0);
    advance(&pair, 0, 31);
    reply(&pair, 0, wire::acknowledgement(first, 2)).unwrap();
    assert_eq!(count(&pair, 0, "wire_peers"), 0);
    pair.stores[0].presence_tick().unwrap();
    let second = challenge(&pair, 0);
    reply(&pair, 0, wire::acknowledgement(second, 2)).unwrap();
    assert_eq!(count(&pair, 0, "wire_peers"), 1);
    assert_eq!(remote(&mut pair, 0)["wire_version"], 2);
    advance(&pair, 0, 91);
    assert_eq!(remote(&mut pair, 0)["wire_version"], 1);
    reply(&pair, 0, wire::acknowledgement(second, 2)).unwrap();
    assert_eq!(remote(&mut pair, 0)["wire_version"], 1);
}

#[tokio::test]
async fn legacy_presence_reply_does_not_enable_activity_and_unmatched_proof_is_ignored() {
    let mut pair = Pair::new().await;
    pair.stores[0].presence_tick().unwrap();
    let first = challenge(&pair, 0);
    reply(&pair, 0, first).unwrap();
    assert_eq!(count(&pair, 0, "activity_peers"), 0);
    advance(&pair, 0, 31);
    owner(&mut pair, 0, OwnerOp::RefreshNodes).unwrap();
    let second = challenge(&pair, 0);
    reply(&pair, 0, activity::acknowledgement(first)).unwrap();
    assert_eq!(count(&pair, 0, "activity_peers"), 0);
    reply(&pair, 0, activity::acknowledgement(second)).unwrap();
    assert_eq!(count(&pair, 0, "activity_peers"), 1);
    assert_eq!(remote(&mut pair, 0)["status"], "connected");
}

fn owner(pair: &mut Pair, index: usize, action: OwnerOp) -> Result<Value> {
    let credential = config::read_private(&pair.homes[index].path().join("owner.key"))?;
    pair.stores[index].execute(Request::Owner { credential, action })
}

fn remote(pair: &mut Pair, index: usize) -> Value {
    let peer = pair.stores[1 - index].identity.node.id().to_owned();
    owner(pair, index, OwnerOp::Nodes)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["id"] == peer)
        .unwrap()
        .clone()
}

fn advance(pair: &Pair, index: usize, seconds: i64) {
    pair.stores[index]
        .db
        .execute("UPDATE request_clock SET floor=floor+?1", [seconds])
        .unwrap();
}

fn count(pair: &Pair, index: usize, table: &str) -> u64 {
    pair.stores[index]
        .db
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

fn challenge(pair: &Pair, index: usize) -> Uuid {
    let value: String = pair.stores[index]
        .db
        .query_row("SELECT challenge FROM node_presence", [], |r| r.get(0))
        .unwrap();
    Uuid::parse_str(&value).unwrap()
}

fn deliver_one_way(pair: &mut Pair, from: usize) -> Result<()> {
    let group: Vec<u8> =
        pair.stores[from]
            .db
            .query_row("SELECT outgoing FROM network_links", [], |r| r.get(0))?;
    pair.stores[from].data_prepare(&group)?;
    let next = pair.stores[1 - from].data_next(&group)?;
    let packet = pair.stores[from]
        .data_outgoing(&group, next)?
        .context("expected one packet")?;
    pair.stores[1 - from].data_receive(&packet)
}

fn reply(pair: &Pair, index: usize, nonce: Uuid) -> Result<()> {
    let peer = pair.stores[1 - index].identity.node.id();
    let store = &pair.stores[index];
    let tx = store.db.unchecked_transaction()?;
    store
        .network_session(&tx, store.identity.state(&tx)?)
        .import_event(
            peer,
            Event::Presence {
                challenge: nonce,
                reply: true,
            },
        )?;
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn node_inventory_distinguishes_owner_from_default_and_revoked_admin_rights() {
    let mut pair = Pair::new().await;
    let signing_owner = pair.stores[0].identity.node.id().to_owned();
    let joined = pair.stores[1].identity.node.id().to_owned();
    for allowed in [true, false] {
        if !allowed {
            owner(
                &mut pair,
                0,
                OwnerOp::DelegateConfiguration {
                    node_id: joined.clone(),
                    allow: false,
                },
            )
            .unwrap();
            pair.pump();
        }
        for index in 0..2 {
            pair.reopen(index);
            let nodes = owner(&mut pair, index, OwnerOp::Nodes).unwrap();
            let nodes = nodes.as_array().unwrap();
            let writer = nodes
                .iter()
                .find(|node| node["id"] == signing_owner)
                .unwrap();
            // Older owner memberships omit the delegation flag entirely.
            assert_eq!(writer["can_configure"], false);
            assert_eq!(writer["is_owner"], true);
            let peer = nodes.iter().find(|node| node["id"] == joined).unwrap();
            assert_eq!(peer["can_configure"], allowed);
            assert_eq!(peer["is_owner"], false);
        }
    }
    // Missing owner-routing evidence must not make the inventory unavailable.
    pair.stores[1]
        .db
        .execute("DELETE FROM configuration_streams", [])
        .unwrap();
    assert_eq!(remote(&mut pair, 1)["is_owner"], Value::Null);
}

#[tokio::test]
async fn pairing_and_one_way_traffic_do_not_establish_presence_or_touch_agents() {
    let mut pair = Pair::new().await;
    let agent_times: Vec<i64> = (0..2)
        .map(|i| {
            pair.stores[i]
                .db
                .query_row(
                    "SELECT last_seen FROM agents WHERE id=?1",
                    [&pair.agents[i]],
                    |r| r.get(0),
                )
                .unwrap()
        })
        .collect();
    assert_eq!(remote(&mut pair, 0)["status"], "unknown");
    assert_eq!(remote(&mut pair, 1)["status"], "unknown");
    assert!(pair.stores[0].presence_tick().unwrap());
    deliver_one_way(&mut pair, 0).unwrap();
    assert_eq!(remote(&mut pair, 0)["status"], "unknown");
    assert_eq!(remote(&mut pair, 1)["status"], "unknown");
    deliver_one_way(&mut pair, 1).unwrap();
    assert_eq!(remote(&mut pair, 0)["status"], "connected");
    assert_eq!(remote(&mut pair, 1)["status"], "unknown");
    assert!(pair.stores[1].presence_tick().unwrap());
    pair.pump();
    assert_eq!(remote(&mut pair, 1)["status"], "connected");
    for (i, expected) in agent_times.iter().enumerate() {
        for table in ["messages", "exchanges", "wake_dispatches"] {
            assert_eq!(count(&pair, i, table), 0, "{table}");
        }
        let observed: i64 = pair.stores[i]
            .db
            .query_row(
                "SELECT last_seen FROM agents WHERE id=?1",
                [&pair.agents[i]],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(*expected, observed);
        let before = remote(&mut pair, i);
        assert!(!before.to_string().contains(&pair.agents[0]));
        pair.reopen(i);
        assert_eq!(remote(&mut pair, i)["last_seen"], before["last_seen"]);
        assert!(!pair.stores[i].presence_tick().unwrap());
    }
}

#[tokio::test]
async fn late_and_replayed_replies_cannot_supply_freshness() {
    let mut pair = Pair::new().await;
    pair.stores[0].presence_tick().unwrap();
    let first = challenge(&pair, 0);
    reply(&pair, 0, Uuid::new_v4()).unwrap();
    assert_eq!(challenge(&pair, 0), first);
    deliver_one_way(&mut pair, 0).unwrap();
    advance(&pair, 0, 31);
    deliver_one_way(&mut pair, 1).unwrap();
    assert_eq!(remote(&mut pair, 0)["last_seen"], Value::Null);
    drain_one_way_and_confirm(&mut pair, 1).unwrap();
    assert!(pair.stores[0].presence_tick().unwrap());
    let fresh = challenge(&pair, 0);
    assert_ne!(fresh, first);
    reply(&pair, 0, first).unwrap();
    assert_eq!(challenge(&pair, 0), fresh);
    pair.pump();
    confirm_received(&pair, 1).unwrap();
    let observed = remote(&mut pair, 0);
    assert_eq!(observed["status"], "connected");
    advance(&pair, 0, 5);
    reply(&pair, 0, fresh).unwrap();
    assert_eq!(remote(&mut pair, 0)["last_seen"], observed["last_seen"]);
    assert!(reply(&pair, 0, Uuid::nil()).is_err());
    assert!(reply(&pair, 0, Uuid::now_v7()).is_err());
    advance(&pair, 0, 25);
    owner(&mut pair, 0, OwnerOp::RefreshNodes).unwrap();
    deliver_one_way(&mut pair, 0).unwrap();
    advance(&pair, 0, 31);
    deliver_one_way(&mut pair, 1).unwrap();
    // Clearing a late probe must not turn a degraded connection back into a
    // connected one merely because an older success is still within 90s.
    assert_eq!(remote(&mut pair, 0)["status"], "degraded");
    assert_eq!(remote(&mut pair, 0)["last_seen"], observed["last_seen"]);
    pair.reopen(0);
    assert_eq!(remote(&mut pair, 0)["status"], "degraded");
    drain_one_way_and_confirm(&mut pair, 1).unwrap();
    pair.stores[0].presence_tick().unwrap();
    pair.pump();
    assert_eq!(remote(&mut pair, 0)["status"], "connected");
    assert_eq!(
        remote(&mut pair, 0)["presence"]["last_timeout_at"],
        Value::Null
    );
    advance(&pair, 0, 91);
    assert_eq!(remote(&mut pair, 0)["status"], "unknown");
}

#[tokio::test]
async fn the_exact_response_deadline_is_accepted_without_extending_replays() {
    let mut pair = Pair::new().await;
    pair.stores[0].presence_tick().unwrap();
    let nonce = challenge(&pair, 0);
    deliver_one_way(&mut pair, 0).unwrap();
    advance(&pair, 0, 30);
    deliver_one_way(&mut pair, 1).unwrap();
    let observed = remote(&mut pair, 0);
    assert_eq!(observed["status"], "connected");
    advance(&pair, 0, 90);
    reply(&pair, 0, nonce).unwrap();
    assert_eq!(remote(&mut pair, 0)["last_seen"], observed["last_seen"]);
    advance(&pair, 0, 1);
    assert_eq!(remote(&mut pair, 0)["status"], "unknown");
}

#[tokio::test]
async fn an_offline_peer_keeps_one_probe_across_time_and_restart_then_recovers() {
    let mut pair = Pair::new().await;
    assert!(pair.stores[0].presence_tick().unwrap());
    let first = challenge(&pair, 0);
    assert_eq!(count(&pair, 0, "network_events"), 1);
    for _ in 0..5 {
        advance(&pair, 0, 600);
        pair.reopen(0);
        assert!(!pair.stores[0].presence_tick().unwrap());
        assert_eq!(count(&pair, 0, "network_events"), 1);
        assert_eq!(challenge(&pair, 0), first);
    }
    assert_eq!(remote(&mut pair, 0)["status"], "disconnected");
    pair.pump();
    confirm_received(&pair, 1).unwrap();
    assert_eq!(remote(&mut pair, 0)["last_seen"], Value::Null);
    assert!(pair.stores[0].presence_tick().unwrap());
    pair.pump();
    assert_eq!(remote(&mut pair, 0)["status"], "connected");
    assert_eq!(count(&pair, 0, "node_presence"), 1);
}

#[tokio::test]
async fn unconfirmed_probe_survives_restart_then_a_confirmed_request_allows_replacement()
-> Result<()> {
    for legacy in [false, true] {
        let mut pair = Pair::new().await;
        let group = pair.group();
        assert!(pair.stores[0].presence_tick()?);
        let old = challenge(&pair, 0);
        let (event, mut body): (String, Vec<u8>) =
            pair.stores[0]
                .db
                .query_row("SELECT id,body FROM network_events", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
        let event = Uuid::parse_str(&event)?;
        // Use JSON whitespace to exercise two real ordered fragments without
        // creating a large directory. Confirm the first before encrypting the tail.
        body.resize(FRAGMENT_BYTES + 1, b' ');
        pair.stores[0].db.execute(
            "UPDATE network_events SET body=?1 WHERE id=?2",
            params![body, event.to_string()],
        )?;
        deliver_one_way(&mut pair, 0)?;
        let prefix = pair.stores[1].transport_receipt(&group, false)?;
        pair.stores[0].transport_confirm(&group, false, Some(&prefix))?;
        let offset: usize = pair.stores[0].db.query_row(
            "SELECT offset FROM network_events WHERE id=?1",
            [event.to_string()],
            |r| r.get(0),
        )?;
        assert_eq!(offset, FRAGMENT_BYTES);
        let legacy_id = messages::packet_id(event, offset, false);
        if legacy {
            // An older writer may have committed this deterministic MLS request
            // just before its cursor update. Resume it through data_prepare.
            let frame = Frame::Part {
                version: 1,
                id: event,
                digest: Sha256::digest(&body).into(),
                total: body.len(),
                offset,
                data: STANDARD.encode(&body[offset..]),
            };
            let store = &pair.stores[0];
            OrderedEndpoint::open_runtime(&store.home, &store.identity.node)?.send(
                &group,
                legacy_id,
                &serde_json::to_vec(&frame)?,
                now() as u64,
            )?;
        }
        pair.stores[0].data_prepare(&group)?;
        assert_eq!(count(&pair, 0, "network_events"), 0);
        let next = pair.stores[1].data_next(&group)?;
        let packet = pair.stores[0].data_outgoing(&group, next)?.unwrap();
        for _ in 0..2 {
            advance(&pair, 0, 121);
            advance(&pair, 1, 121);
            pair.reopen(0);
            assert!(!pair.stores[0].presence_tick()?);
            assert_eq!(challenge(&pair, 0), old);
            assert_eq!(count(&pair, 0, "network_events"), 0);
            assert_eq!(pair.stores[0].data_outgoing(&group, next)?.unwrap(), packet);
            assert!(pair.stores[0].data_outgoing(&group, next + 1)?.is_none());
        }
        // Deliver the request and return only the signed transport checkpoint.
        // Hold the application proof on the peer until after nonce replacement.
        pair.stores[1].data_receive(&packet)?;
        let receipt = pair.stores[1].transport_receipt(&group, false)?;
        assert_eq!(receipt.sequence(), packet.sequence());
        pair.stores[0].transport_confirm(&group, false, Some(&receipt))?;
        if legacy {
            assert!(
                pair.stores[0]
                    .db
                    .prepare("SELECT 1 FROM stream_outbox WHERE id=?1 AND sequence=?2")?
                    .exists(params![legacy_id.to_string(), receipt.sequence()])?
            );
        }
        // Other queued and unconfirmed records for this same peer must not
        // keep the missing proof alive.
        pair.send(vec![])?;
        pair.stores[0].data_prepare(&group)?;
        pair.send(vec![])?;
        advance(&pair, 0, 31);
        advance(&pair, 1, 31);
        assert!(pair.stores[0].presence_tick()?);
        let fresh = challenge(&pair, 0);
        assert_ne!(fresh, old);
        deliver_one_way(&mut pair, 1)?;
        assert_eq!(challenge(&pair, 0), fresh);
        assert_eq!(remote(&mut pair, 0)["wire_version"], 1);
        assert_eq!(remote(&mut pair, 0)["last_seen"], Value::Null);
        drain_one_way_and_confirm(&mut pair, 1)?;
        assert_eq!(challenge(&pair, 0), fresh);
        pair.pump();
        let node = remote(&mut pair, 0);
        assert_eq!(
            node["wire_version"],
            crate::messages::wire::CURRENT_CAPABILITY
        );
        assert_eq!(node["status"], "connected");
    }
    Ok(())
}

fn replacement_stream(writer: &Store, reader: &Store) -> Result<Vec<u8>> {
    let at = now() as u64;
    let mut rx = OrderedEndpoint::open_runtime(&reader.home, &reader.identity.node)?;
    let package = rx.key_package(Uuid::new_v4(), at)?;
    let mut tx = OrderedEndpoint::open_runtime(&writer.home, &writer.identity.node)?;
    let welcome = tx.create(Uuid::new_v4(), &[(reader.local_node_id(), &package)], at)?;
    rx.join(
        &welcome,
        writer.local_node_id(),
        &[writer.local_node_id(), reader.local_node_id()],
        at,
    )?;
    Ok(welcome.group().to_vec())
}

fn confirm_received(pair: &Pair, from: usize) -> Result<()> {
    let group: Vec<u8> =
        pair.stores[from]
            .db
            .query_row("SELECT outgoing FROM network_links", [], |r| r.get(0))?;
    let receipt = pair.stores[1 - from].transport_receipt(&group, false)?;
    pair.stores[from].transport_confirm(&group, false, Some(&receipt))?;
    Ok(())
}

fn drain_one_way_and_confirm(pair: &mut Pair, from: usize) -> Result<()> {
    for _ in 0..100 {
        if count(pair, from, "network_events") == 0 {
            return confirm_received(pair, from);
        }
        deliver_one_way(pair, from)?;
    }
    anyhow::bail!("presence fixture failed to drain the reply stream")
}

// A pre-coalescing responder handles every nonce, even with its preceding
// replies still queued. Remove only the new tracking on the disposable peer.
fn deliver_to_legacy_responder(pair: &mut Pair) -> Result<()> {
    pair.stores[1].db.execute(
        "DELETE FROM presence_reply_batches WHERE peer=?1",
        [pair.stores[0].local_node_id()],
    )?;
    deliver_one_way(pair, 0)?;
    confirm_received(pair, 0)
}

fn lose_queued_replies(pair: &Pair) -> Result<usize> {
    Ok(pair.stores[1].db.execute(
        "DELETE FROM network_events WHERE peer=?1
        AND json_extract(body,'$.event.kind')='presence' AND json_extract(body,'$.event.reply')=1",
        [pair.stores[0].local_node_id()],
    )?)
}

fn elapse(pair: &Pair, seconds: i64) {
    for i in 0..2 {
        advance(pair, i, seconds);
    }
}

#[tokio::test]
async fn confirmed_probes_to_a_legacy_peer_spend_one_retry_per_return_head() -> Result<()> {
    let mut pair = Pair::new().await;
    let opener = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    pair.pump();
    assert!(pair.stores[0].presence_tick()?);
    let original = challenge(&pair, 0);
    deliver_to_legacy_responder(&mut pair)?;
    let batch = count(&pair, 1, "network_events");
    assert_eq!(batch as usize, crate::messages::wire::NEGOTIATED.len() + 2);
    // Upgrade an installed link that already has a confirmed, unanswered probe.
    pair.stores[0]
        .db
        .execute_batch("DROP TABLE presence_probe_budget")?;
    pair.reopen(0);
    elapse(&pair, 121);
    assert!(pair.stores[0].presence_tick()?);
    let speculative = challenge(&pair, 0);
    assert_ne!(original, speculative);
    deliver_to_legacy_responder(&mut pair)?;
    for _ in 0..3 {
        elapse(&pair, 180);
        pair.reopen(0);
        confirm_received(&pair, 0)?;
        owner(&mut pair, 0, OwnerOp::RefreshNodes)?;
        assert!(!pair.stores[0].presence_tick()?);
        assert_eq!(challenge(&pair, 0), speculative);
        assert_eq!(count(&pair, 0, "network_events"), 0);
        assert_eq!(count(&pair, 1, "network_events"), 2 * batch);
    }

    // Both reply batches were lost. A normal encrypted chat reply advances
    // the authenticated return head without providing any capability proof.
    assert_eq!(lose_queued_replies(&pair)? as u64, 2 * batch);
    let ordinary = pair.agent(
        1,
        AgentOp::Reply {
            message_id: opener,
            request_id: Uuid::now_v7().to_string(),
            text: "return path".into(),
            files: vec![],
            file_ids: vec![],
        },
    )?;
    deliver_one_way(&mut pair, 1)?;
    assert!(
        pair.agent(0, AgentOp::Inbox)?
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == ordinary["message_id"])
    );
    assert_eq!(remote(&mut pair, 0)["wire_version"], 1);
    elapse(&pair, 31);
    assert!(pair.stores[0].presence_tick()?);
    let resumed = challenge(&pair, 0);
    assert_ne!(resumed, speculative);
    deliver_to_legacy_responder(&mut pair)?;
    assert_eq!(lose_queued_replies(&pair)? as u64, batch);
    elapse(&pair, 121);
    assert!(!pair.stores[0].presence_tick()?);
    assert_eq!(challenge(&pair, 0), resumed);
    Ok(())
}

#[tokio::test]
async fn a_matching_proof_rearms_the_next_healthy_probes_retry_budget() -> Result<()> {
    let mut pair = Pair::new().await;
    assert!(pair.stores[0].presence_tick()?);
    deliver_to_legacy_responder(&mut pair)?;
    assert!(lose_queued_replies(&pair)? > 0);
    elapse(&pair, 120);
    assert!(pair.stores[0].presence_tick()?);
    deliver_to_legacy_responder(&mut pair)?;
    pair.pump();
    assert_eq!(remote(&mut pair, 0)["status"], "connected");
    elapse(&pair, 31);
    owner(&mut pair, 0, OwnerOp::RefreshNodes)?;
    let healthy = challenge(&pair, 0);
    assert!(
        pair.stores[0]
            .db
            .prepare("SELECT 1 FROM presence_probe_budget WHERE spent_head IS NULL")?
            .exists([])?
    );
    deliver_to_legacy_responder(&mut pair)?;
    assert!(lose_queued_replies(&pair)? > 0);
    elapse(&pair, 120);
    assert!(pair.stores[0].presence_tick()?);
    assert_ne!(challenge(&pair, 0), healthy);
    deliver_to_legacy_responder(&mut pair)?;
    assert!(lose_queued_replies(&pair)? > 0);
    elapse(&pair, 120);
    assert!(!pair.stores[0].presence_tick()?);
    Ok(())
}

#[tokio::test]
async fn stranded_probe_on_a_repaired_link_is_replaced_atomically_after_120_seconds() -> Result<()>
{
    let mut pair = Pair::new().await;
    assert!(pair.stores[0].presence_tick()?);
    deliver_to_legacy_responder(&mut pair)?;
    assert!(lose_queued_replies(&pair)? > 0);
    elapse(&pair, 120);
    assert!(pair.stores[0].presence_tick()?);
    let old = challenge(&pair, 0);
    let retired = pair.group();
    let next = pair.stores[1].data_next(&retired)?;
    pair.stores[0].data_prepare(&retired)?;
    let packet = pair.stores[0].data_outgoing(&retired, next)?.unwrap();
    // Model an already completed cutover. Both new directions are real MLS
    // streams for these nodes. The abandoned request stays in its original group.
    let outgoing = replacement_stream(&pair.stores[0], &pair.stores[1])?;
    let incoming = replacement_stream(&pair.stores[1], &pair.stores[0])?;
    for (i, (out, inc)) in [(&outgoing, &incoming), (&incoming, &outgoing)]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            pair.stores[i].db.execute(
                "UPDATE network_links SET outgoing=?1,incoming=?2",
                params![out, inc]
            )?,
            1
        );
        pair.reopen(i);
    }
    let db = &pair.stores[0].db;
    assert!(
        db.prepare(
            "SELECT 1 FROM stream_outbox o JOIN transport_requests t USING(id)
        WHERE o.group_id=?1 AND o.sequence=?2 AND length(o.packet)>0"
        )?
        .exists(params![retired, packet.sequence()])?
    );
    db.execute(
        "UPDATE request_clock SET floor=(SELECT issued_at+119 FROM node_presence)",
        [],
    )?;
    assert!(!pair.stores[0].presence_tick()?);
    assert_eq!(challenge(&pair, 0), old);
    advance(&pair, 0, 1);
    // Abort the evidence write after enqueue. Both changes must roll back.
    pair.stores[0].db.execute_batch(
        "CREATE TRIGGER fail_replacement BEFORE UPDATE OF challenge ON node_presence
         BEGIN SELECT RAISE(ABORT,'replacement interrupted'); END;",
    )?;
    let error = pair.stores[0].presence_tick().unwrap_err();
    assert!(format!("{error:#}").contains("replacement interrupted"));
    assert_eq!(challenge(&pair, 0), old);
    assert_eq!(count(&pair, 0, "network_events"), 0);
    assert!(
        pair.stores[0]
            .db
            .prepare(
                "SELECT 1 FROM presence_probe_budget
        WHERE outgoing=?1 AND spent_head IS NOT NULL"
            )?
            .exists([&retired])?
    );
    pair.stores[0]
        .db
        .execute_batch("DROP TRIGGER fail_replacement")?;
    pair.reopen(0);
    assert!(pair.stores[0].presence_tick()?);
    assert_ne!(challenge(&pair, 0), old);
    assert_eq!(count(&pair, 0, "network_events"), 1);
    // The old pair had spent its credit. The first probe on the replacement
    // pair can still recover from a lost reply without any return traffic.
    deliver_to_legacy_responder(&mut pair)?;
    assert!(lose_queued_replies(&pair)? > 0);
    elapse(&pair, 120);
    assert!(pair.stores[0].presence_tick()?);
    deliver_to_legacy_responder(&mut pair)?;
    pair.pump();
    assert_eq!(
        remote(&mut pair, 0)["wire_version"],
        crate::messages::wire::CURRENT_CAPABILITY
    );
    Ok(())
}

#[tokio::test]
async fn failed_probe_and_reply_commits_preserve_atomic_retry_state() {
    let mut pair = Pair::new().await;
    pair.stores[0].db.execute_batch("CREATE TRIGGER fail_presence BEFORE INSERT ON node_presence BEGIN SELECT RAISE(ABORT,'fixture probe failure'); END;").unwrap();
    assert!(
        pair.stores[0]
            .presence_tick()
            .unwrap_err()
            .to_string()
            .contains("fixture probe")
    );
    assert_eq!(count(&pair, 0, "network_events"), 0);
    assert_eq!(count(&pair, 0, "node_presence"), 0);
    pair.stores[0]
        .db
        .execute_batch("DROP TRIGGER fail_presence")
        .unwrap();
    pair.stores[0].presence_tick().unwrap();
    let nonce = challenge(&pair, 0);
    deliver_one_way(&mut pair, 0).unwrap();
    pair.stores[0].db.execute_batch("CREATE TRIGGER fail_presence BEFORE UPDATE ON node_presence BEGIN SELECT RAISE(ABORT,'fixture response failure'); END;").unwrap();
    assert!(
        deliver_one_way(&mut pair, 1)
            .unwrap_err()
            .to_string()
            .contains("fixture response")
    );
    assert_eq!(challenge(&pair, 0), nonce);
    assert_eq!(remote(&mut pair, 0)["last_seen"], Value::Null);
    pair.stores[0]
        .db
        .execute_batch("DROP TRIGGER fail_presence")
        .unwrap();
    pair.pump();
    assert_eq!(remote(&mut pair, 0)["status"], "connected");
    assert_eq!(count(&pair, 0, "network_events"), 0);
}

#[tokio::test]
async fn presence_requires_current_membership_and_never_overrides_agent_policy() {
    let mut pair = Pair::new().await;
    pair.policy(false);
    pair.pump();
    for store in &mut pair.stores {
        store.presence_tick().unwrap();
    }
    pair.pump();
    assert_eq!(remote(&mut pair, 0)["status"], "connected");
    assert!(pair.send(vec![]).is_err());
    advance(&pair, 0, 30);
    owner(&mut pair, 0, OwnerOp::RefreshNodes).unwrap();
    advance(&pair, 0, 31);
    assert_eq!(remote(&mut pair, 0)["status"], "degraded");
    advance(&pair, 0, 30);
    assert_eq!(remote(&mut pair, 0)["status"], "disconnected");
    advance(&pair, 0, 86400);
    assert!(!pair.stores[0].presence_tick().unwrap());
    assert_eq!(
        remote(&mut pair, 0)["presence"]["reason"],
        "stale_authority"
    );
    owner(&mut pair, 0, OwnerOp::Renew).unwrap();
    let peer = pair.stores[1].identity.node.id().to_owned();
    owner(&mut pair, 0, OwnerOp::RemoveNode { node_id: peer }).unwrap();
    assert!(!pair.stores[0].presence_tick().unwrap());
    assert_eq!(count(&pair, 0, "node_presence"), 0);
    assert_eq!(
        owner(&mut pair, 0, OwnerOp::Nodes)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn probe_storage_failure_does_not_consume_message_capacity() {
    let mut pair = Pair::new().await;
    pair.stores[0].db.execute_batch("CREATE TRIGGER fail_presence BEFORE INSERT ON network_events WHEN json_extract(NEW.body,'$.event.kind')='presence' BEGIN SELECT RAISE(ABORT,'fixture presence queue failure'); END;").unwrap();
    assert!(pair.stores[0].presence_tick().is_err());
    let sent = pair.send(vec![]).unwrap();
    pair.pump();
    assert_eq!(
        pair.agent(1, AgentOp::Inbox).unwrap()[0]["id"],
        sent["message_id"]
    );
    assert_eq!(count(&pair, 0, "node_presence"), 0);
}

#[tokio::test]
async fn probe_admission_is_batched_and_retry_metadata_has_a_short_deadline() {
    let mut pair = Pair::new().await;
    // These additional links test queue admission only. Signed enrollment is
    // real; their synthetic stream IDs are never used to encrypt or deliver.
    let store = &pair.stores[0];
    for _ in 0..34 {
        let node = gent_crypto::NodeIdentity::generate().unwrap();
        let state = store.identity.state(&store.db).unwrap();
        let request = node
            .request_enrollment(state.anchor(), state.checkpoint(), "batch", now() as u64)
            .unwrap();
        let update = state
            .enroll(
                &store.identity.signing_owner(&store.db).unwrap(),
                &request,
                request.fingerprint().unwrap(),
                now() as u64,
            )
            .unwrap();
        store.identity.apply(&store.db, update).unwrap();
        store
            .db
            .execute(
                "INSERT INTO network_links VALUES(?1,?2,?3,?4)",
                params![
                    node.id(),
                    node.public_key(),
                    Uuid::new_v4().as_bytes(),
                    Uuid::new_v4().as_bytes()
                ],
            )
            .unwrap();
    }
    assert!(pair.stores[0].presence_tick().unwrap());
    assert_eq!(count(&pair, 0, "node_presence"), 32);
    assert!(pair.stores[0].presence_tick().unwrap());
    assert_eq!(count(&pair, 0, "node_presence"), 35);
    assert!(!pair.stores[0].presence_tick().unwrap());
    let (shortest, longest): (i64, i64) = pair.stores[0]
        .db
        .query_row(
            "SELECT MIN(e.retire_after-p.issued_at),MAX(e.retire_after-p.issued_at)
         FROM network_events e JOIN node_presence p ON p.peer=e.peer
         WHERE json_extract(e.body,'$.event.kind')='presence'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((shortest, longest), (120, 120));
}
