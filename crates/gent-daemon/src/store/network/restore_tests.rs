use super::*;
use gent_protocol::babysitter::{ChatOrigin, ForegroundInput, ForegroundInputs};
use gent_protocol::notifications::Failure;
use gent_protocol::wake::WakeTarget;

fn fence(pair: &Pair, index: usize, restored: bool) -> Result<()> {
    let store = &pair.stores[index];
    let peer = pair.stores[1 - index].local_node_id();
    let tx = store.db.unchecked_transaction()?;
    let (outgoing, incoming): (Vec<u8>, Vec<u8>) = tx.query_row(
        "SELECT outgoing,incoming FROM network_links WHERE peer=?1",
        [peer],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    restore::fence(
        &tx,
        &store.identity.state(&tx)?,
        store.local_node_id(),
        peer,
        &outgoing,
        &incoming,
        restored,
    )?;
    tx.commit()?;
    Ok(())
}

fn status(pair: &mut Pair, side: usize, message: &str) -> Result<Value> {
    pair.agent(
        side,
        AgentOp::MessageStatus {
            message_id: message.to_owned(),
        },
    )
}

// Use the native adapter's store operations. The synthetic host reports the
// observed turn; WakeDirectObserve writes the actual acknowledgment and journal.
fn submitted_input(pair: &mut Pair, thread: Uuid, at: i64) -> Result<(String, ForegroundInputs)> {
    let message: String = serde_json::from_value(pair.send(vec![])?["message_id"].clone())?;
    pair.pump();
    pair.stores[1]
        .db
        .execute("UPDATE request_clock SET floor=?1", [at])?;
    let turn = Uuid::new_v4();
    let client = Uuid::new_v4();
    let target = WakeTarget::Codex {
        thread_id: thread.to_string(),
    };
    let claim = pair.agent(
        1,
        AgentOp::WakeDirectClaim {
            message_id: message.clone(),
            attempt_id: client.to_string(),
            target: target.clone(),
            explicit_reply_prompt: true,
            reply_prompt_version: Some(gent_protocol::wake::PromptFormat::VERSION),
        },
    )?;
    assert_eq!(claim["may_submit"], true);
    pair.agent(
        1,
        AgentOp::WakeDirectObserve {
            message_id: message.clone(),
            attempt_id: client.to_string(),
            target,
            turn_id: turn.to_string(),
        },
    )?;
    let claimed = claim["record"]["claimed_at"].as_i64().unwrap();
    Ok((
        message,
        ForegroundInputs {
            thread,
            turn,
            started_at: claimed - 2,
            inputs: vec![ForegroundInput {
                client,
                sha256: serde_json::from_value(claim["record"]["direct"]["input_hash"].clone())?,
                received_at_ms: claimed * 1000,
            }],
        },
    ))
}

#[tokio::test]
async fn restore_fence_denies_native_retries_from_acked_wakes_and_preserves_fresh_inputs()
-> Result<()> {
    for kind in ["direct", "mixed", "goal"] {
        let mut pair = Pair::new().await;
        config::set_ordinary_babysitter_enabled(pair.homes[1].path(), true)?;
        let thread = Uuid::new_v4();
        let at = now() + 10;
        let (message, old) = submitted_input(&mut pair, thread, at)?;
        let (_, unclaimed) = submitted_input(&mut pair, thread, at + 6)?;
        let claim = |mut proof: ForegroundInputs, failed_at| {
            let turn = proof.turn;
            let reason = Failure::ToolSchema;
            if kind == "goal" {
                return AgentOp::BabysitterClaim {
                    goal: "a".repeat(64),
                    turn,
                    failed_at,
                    reason,
                };
            }
            let origin = if kind == "mixed" {
                proof.inputs.insert(
                    0,
                    ForegroundInput {
                        client: Uuid::new_v4(),
                        sha256: "f".repeat(64),
                        received_at_ms: proof.started_at * 1000,
                    },
                );
                ChatOrigin::ForegroundInputs(proof)
            } else {
                ChatOrigin::DirectHandoff {
                    item: Uuid::new_v4(),
                    proof,
                }
            };
            AgentOp::BabysitterChatClaim {
                turn,
                failed_at,
                reason,
                origin,
            }
        };
        let check = |attempt| {
            if kind == "goal" {
                AgentOp::BabysitterCheck { attempt }
            } else {
                AgentOp::BabysitterChatCheck { attempt }
            }
        };
        let wake = OwnerOp::WakeShow {
            message_id: message.clone(),
        };
        let journal = pair.owner(1, wake.clone())?;
        assert_eq!(journal["state"], "submitted");
        // A healthy counterpart can still use its own acknowledged wake.
        fence(&pair, 1, false)?;
        pair.stores[1]
            .db
            .execute("UPDATE request_clock SET floor=?1", [at + 8])?;
        let attempt = serde_json::from_value(pair.agent(1, claim(old, at + 8))?["claim"].clone())
            .with_context(|| format!("{kind} pre-fence reservation"))?;
        fence(&pair, 1, true)?;
        pair.reopen(1);
        assert_eq!(pair.owner(1, wake)?, journal);
        let delivery = status(&mut pair, 1, &message)?;
        assert_eq!(delivery["state"], "delivered");
        assert_eq!(delivery["recipient_acknowledged"], true);
        assert_eq!(pair.agent(1, check(attempt))?["eligible"], false, "{kind}");
        // Both the handoff cooldown and the goal backoff are 15 seconds.
        // Exercise the stale turn after either would have allowed a fresh claim.
        pair.stores[1]
            .db
            .execute("UPDATE request_clock SET floor=?1", [at + 26])?;
        assert!(
            pair.agent(1, claim(unclaimed, at + 8))?["claim"].is_null(),
            "{kind}"
        );
        let db = &pair.stores[1].db;
        assert!(db.prepare("SELECT 1 FROM restore_fenced_wakes f JOIN network_links l
            ON l.peer=f.peer AND l.outgoing=f.outgoing AND l.incoming=f.incoming WHERE f.message=?1")?
            .exists([&message])?);
        let (_, fresh) = submitted_input(&mut pair, thread, at + 30)?;
        fence(&pair, 1, true)?;
        pair.stores[1]
            .db
            .execute("UPDATE request_clock SET floor=?1", [at + 48])?;
        let attempt =
            serde_json::from_value(pair.agent(1, claim(fresh, at + 32))?["claim"].clone())
                .with_context(|| format!("{kind} post-fence reservation"))?;
        assert_eq!(pair.agent(1, check(attempt))?["eligible"], true, "{kind}");
    }
    Ok(())
}

#[tokio::test]
async fn restore_fence_preserves_fresh_queue_retries_and_authenticated_results() -> Result<()> {
    let mut pair = Pair::new().await;
    let done = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    pair.pump();
    pair.agent(
        1,
        AgentOp::Ack {
            message_id: done.clone(),
        },
    )?;
    pair.pump();
    let request = Uuid::now_v7().to_string();
    let delayed_ack = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    pair.pump();
    pair.agent(
        1,
        AgentOp::Ack {
            message_id: delayed_ack.clone(),
        },
    )?;
    let send = AgentOp::Send {
        recipient: pair.agents[1].clone(),
        request_id: request.clone(),
        text: "before restore".into(),
        files: vec![],
        file_ids: vec![],
    };
    let old = pair.agent(0, send.clone())?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = &pair.stores[0].db;
    db.execute(
        "INSERT INTO network_events(id,peer,body) VALUES('unrelated-event','other',x'01')",
        [],
    )?;
    let unrelated_group = b"unrelated-group".as_slice();
    let group: Vec<u8> = db.query_row("SELECT incoming FROM network_links", [], |r| r.get(0))?;
    for incoming in [&group[..], unrelated_group] {
        db.execute(
            "INSERT INTO network_partial VALUES(?1,'part',zeroblob(32),2,x'00')",
            [incoming],
        )?;
        db.execute("INSERT INTO stream_pending(group_id,sequence,digest,packet) VALUES(?1,100,zeroblob(32),x'00')", [incoming])?;
        db.execute(
            "INSERT INTO inbox(group_id,sender,id,body) VALUES(?1,'peer','staged',x'00')",
            [incoming],
        )?;
    }
    db.execute_batch(
        "CREATE TRIGGER fail_restore BEFORE DELETE ON network_events
                      BEGIN SELECT RAISE(ABORT,'test interruption'); END;",
    )?;
    assert!(fence(&pair, 0, true).is_err());
    assert_eq!(status(&mut pair, 0, &old)?["state"], "queued");
    pair.stores[0]
        .db
        .execute_batch("DROP TRIGGER fail_restore")?;
    fence(&pair, 0, true)?;
    pair.reopen(0);
    assert_eq!(status(&mut pair, 0, &done)?["state"], "delivered");
    let old_status = status(&mut pair, 0, &old)?;
    assert_eq!(old_status["state"], "indeterminate");
    assert_eq!(old_status["recipient_acknowledged"], false);
    assert_eq!(pair.agent(0, send)?["message_id"], old);
    let changed = AgentOp::Send {
        recipient: pair.agents[1].clone(),
        request_id: request,
        text: "different".into(),
        files: vec![],
        file_ids: vec![],
    };
    assert!(pair.agent(0, changed).is_err());
    let fresh = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fence(&pair, 0, true)?;
    assert_eq!(status(&mut pair, 0, &fresh)?["state"], "queued");
    let db = &pair.stores[0].db;
    assert!(
        !db.prepare("SELECT 1 FROM network_events WHERE subject=?1")?
            .exists([&old])?
    );
    assert!(
        db.prepare("SELECT 1 FROM network_events WHERE subject=?1")?
            .exists([&fresh])?
    );
    assert!(
        db.prepare("SELECT 1 FROM network_events WHERE peer='other'")?
            .exists([])?
    );
    for table in ["network_partial", "stream_pending", "inbox"] {
        let mut present = db.prepare(&format!("SELECT 1 FROM {table} WHERE group_id=?1"))?;
        assert!(!present.exists([&group])?);
        assert!(present.exists([unrelated_group])?);
    }
    assert_eq!(
        status(&mut pair, 0, &delayed_ack)?["state"],
        "indeterminate"
    );
    pair.pump();
    assert_eq!(status(&mut pair, 0, &delayed_ack)?["state"], "delivered");
    let visible = pair.agent(1, AgentOp::Inbox)?;
    let inbox = visible.as_array().unwrap();
    assert!(inbox.iter().any(|m| m["id"] == fresh));
    assert!(inbox.iter().all(|m| m["id"] != old));
    Ok(())
}

#[tokio::test]
async fn restore_fence_holds_only_the_restored_receivers_wakes_and_keeps_evidence() -> Result<()> {
    let mut pair = Pair::new().await;
    let msg = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let unclaimed = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    pair.pump();
    let target = WakeTarget::Codex {
        thread_id: Uuid::new_v4().to_string(),
    };
    let attempt = Uuid::new_v4().to_string();
    let claim = AgentOp::WakeClaim {
        message_id: msg.clone(),
        attempt_id: attempt.clone(),
        target: target.clone(),
    };
    assert_eq!(pair.agent(1, claim.clone())?["may_submit"], true);
    let check = AgentOp::WakeCheck {
        message_id: msg.clone(),
        attempt_id: attempt,
        target: target.clone(),
    };
    assert_eq!(pair.agent(1, check.clone())?["eligible"], true);
    let work = AgentOp::WorkBegin {
        message_id: msg.clone(),
        expect_revision: 0,
        description: "review fixture".into(),
    };
    assert_eq!(pair.agent(1, work.clone())?["started_now"], true);
    let attachment = pair.relay_attach();
    let turn = pair.agent(
        0,
        AgentOp::RelaySend {
            attachment_id: attachment,
            request_id: Uuid::now_v7().to_string(),
            text: "relay".into(),
            files: vec![],
            file_ids: vec![],
        },
    )?["turn_id"]
        .as_str()
        .unwrap()
        .to_owned();
    pair.pump();
    pair.agent(
        1,
        AgentOp::Ack {
            message_id: turn.clone(),
        },
    )?;
    // A healthy counterpart retains its committed inbound messages and claim.
    fence(&pair, 1, false)?;
    assert_eq!(pair.agent(1, check.clone())?["eligible"], true);
    assert_eq!(status(&mut pair, 1, &unclaimed)?["state"], "queued");
    // A separately proven local rollback must also hold those messages.
    fence(&pair, 1, true)?;
    pair.reopen(1);
    assert_eq!(status(&mut pair, 1, &unclaimed)?["state"], "indeterminate");
    assert_eq!(pair.agent(1, check)?["eligible"], false);
    assert_eq!(pair.agent(1, claim)?["may_submit"], false);
    assert_eq!(pair.agent(1, work)?["started_now"], false);
    assert_eq!(
        pair.agent(1, AgentOp::WorkStatus { message_id: msg })?["record"]["state"],
        "started"
    );
    assert!(
        pair.agent(
            1,
            AgentOp::WorkBegin {
                message_id: unclaimed.clone(),
                expect_revision: 0,
                description: "old action".into()
            }
        )
        .is_err()
    );
    assert!(
        pair.agent(
            1,
            AgentOp::WakeClaim {
                message_id: unclaimed,
                attempt_id: Uuid::new_v4().to_string(),
                target
            }
        )
        .is_err()
    );
    assert!(
        pair.agent(1, AgentOp::WakePending)?["pending"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        pair.agent(1, AgentOp::Inbox)?
            .as_array()
            .unwrap()
            .is_empty()
    );
    fence(&pair, 0, false)?;
    assert_eq!(
        pair.agent(
            0,
            AgentOp::RelayTurnStatus {
                turn_id: turn,
                after_message_id: None
            }
        )?["state"],
        "indeterminate"
    );
    Ok(())
}
