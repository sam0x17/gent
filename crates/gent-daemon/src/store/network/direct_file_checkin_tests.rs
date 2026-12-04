//! Exercise the local transfer journal with the same operations used by MCP and QUIC.
use super::*;

fn snapshots(pair: &Pair, side: usize, offer: &Offer) -> Result<Vec<(String, u64, bool)>> {
    let mut stmt = pair.stores[side].db.prepare(
        "SELECT message_id,local_chat,direction,name,size_bytes,state,transferred_bytes,progress
         FROM direct_file_checkins ORDER BY event_id",
    )?;
    let mut rows = stmt.query([])?;
    let size = std::fs::metadata(&offer.source)?.len();
    let mut snapshots = Vec::new();
    while let Some(row) = rows.next()? {
        assert_eq!(row.get_ref(0)?.as_str()?, offer.id);
        assert_eq!(row.get_ref(1)?.as_str()?, pair.agents[side]);
        assert_eq!(row.get_ref(2)?.as_str()?, ["send", "receive"][side]);
        assert_eq!(row.get_ref(3)?.as_str()?, "sample.bin");
        assert_eq!(row.get_ref(4)?.as_str()?.parse::<u64>()?, size);
        snapshots.push((row.get(5)?, row.get_ref(6)?.as_str()?.parse()?, row.get(7)?));
    }
    Ok(snapshots)
}

fn expect_side(
    pair: &Pair,
    offer: &Offer,
    side: usize,
    expected: &[(&str, u64, bool)],
) -> Result<()> {
    let events = snapshots(pair, side, offer)?;
    let mut observed = events.iter().map(|(s, n, p)| (s.as_str(), *n, *p));
    // On the receiver, the ordinary offer already appears in the inbox.
    if side == 0 {
        assert_eq!(observed.next(), Some(("offered", 0, false)));
    }
    assert_eq!(observed.collect::<Vec<_>>(), expected, "side {side}");
    Ok(())
}

fn expect_both(pair: &Pair, offer: &Offer, expected: &[(&str, u64, bool)]) -> Result<()> {
    expect_side(pair, offer, 0, expected)?;
    expect_side(pair, offer, 1, expected)
}

fn tick_at(pair: &mut Pair, at: i64) -> Result<()> {
    for store in &mut pair.stores {
        store
            .db
            .execute("UPDATE request_clock SET floor=?1", [at])?;
        store.direct_file_checkin_tick()?;
    }
    Ok(())
}

fn begin(pair: &mut Pair, offer: &Offer) -> Result<()> {
    assert_eq!(pair.agent(1, accept(&offer.id))?["state"], "accepted");
    pair.stores[0].direct_file_source(&offer.receiver, &offer.id, 0)?;
    Ok(())
}

fn copy_range(pair: &mut Pair, offer: &Offer, offset: u64, len: usize) -> Result<()> {
    let bytes = pair.stores[0]
        .direct_file_source(&offer.receiver, &offer.id, offset)?
        .read(offset, len)?;
    pair.stores[0].direct_file_served(&offer.receiver, &offer.id, offset, len)?;
    let next = pair.stores[1]
        .direct_file_sink(&offer.sender, &offer.id, offset)?
        .append(&bytes)?;
    pair.stores[1].direct_file_advance(&offer.sender, &offer.id, offset, next)
}

fn finish(pair: &mut Pair, offer: &Offer, size: u64) -> Result<()> {
    let id = &offer.id;
    let eof = pair.stores[0].direct_file_source(&offer.receiver, id, size)?;
    assert!(eof.read(size, 0)?.is_empty());
    pair.stores[0].direct_file_served(&offer.receiver, id, size, 0)?;
    let verified = pair.stores[1]
        .direct_file_sink(&offer.sender, id, size)?
        .verify_while(|| true)?;
    pair.stores[1].direct_file_finish(&offer.sender, id, size, &verified)?;
    pair.stores[0].direct_file_ack(&offer.receiver, id, size)?;
    pair.stores[1].direct_file_acked(&offer.sender, id)
}

#[tokio::test]
async fn direct_file_checkins_record_transitions_and_crossed_boundaries_once() -> Result<()> {
    let (mut p, o) = offered(&[42; 100]).await?;
    assert_eq!(p.agent(0, o.op.clone())?["message_id"], o.id);
    expect_both(&p, &o, &[])?;
    begin(&mut p, &o)?;
    begin(&mut p, &o)?;
    let mut expected = vec![("accepted", 0, false)];
    expect_both(&p, &o, &expected)?;

    copy_range(&mut p, &o, 0, 1)?;
    expect_side(&p, &o, 0, &expected)?; // Serving a range does not confirm receipt.
    expected.push(("transferring", 1, false));
    expect_side(&p, &o, 1, &expected)?;
    for offset in 1..9 {
        copy_range(&mut p, &o, offset, 1)?;
    }
    expect_both(&p, &o, &expected)?;
    copy_range(&mut p, &o, 9, 1)?;
    expect_side(&p, &o, 0, &expected)?;
    expected.push(("transferring", 10, true));
    expect_side(&p, &o, 1, &expected)?;
    for i in 0..2 {
        p.reopen(i);
        p.agent(i, status(&o.id))?;
    }
    // QUIC may repeat a served range after a lost response.
    p.stores[0].direct_file_served(&o.receiver, &o.id, 9, 1)?;
    p.agent(1, accept(&o.id))?;
    expect_side(&p, &o, 1, &expected)?;
    copy_range(&mut p, &o, 10, 24)?;
    expect_side(&p, &o, 0, &expected)?;
    expected.push(("transferring", 34, true));
    copy_range(&mut p, &o, 34, 66)?;
    expect_side(&p, &o, 0, &expected)?;
    expected.push(("transferring", 100, true));
    expect_side(&p, &o, 1, &expected)?;
    p.stores[0].direct_file_source(&o.receiver, &o.id, 100)?;
    p.stores[0].direct_file_served(&o.receiver, &o.id, 100, 0)?;
    expect_both(&p, &o, &expected)?;
    finish(&mut p, &o, 100)?;
    expected.push(("complete", 100, false));
    p.stores[0].direct_file_ack(&o.receiver, &o.id, 100)?;
    p.stores[1].direct_file_acked(&o.sender, &o.id)?;
    tick_at(&mut p, now() + 601)?;
    expect_both(&p, &o, &expected)
}

#[tokio::test]
async fn direct_file_checkins_report_active_subthreshold_progress_at_five_minutes() -> Result<()> {
    let (mut p, o) = offered(&[0; 100]).await?;
    let start = now() + 10;
    tick_at(&mut p, start)?;
    begin(&mut p, &o)?;
    copy_range(&mut p, &o, 0, 1)?;
    copy_range(&mut p, &o, 1, 1)?;
    let started = [("accepted", 0, false), ("transferring", 1, false)];
    tick_at(&mut p, start + 299)?;
    copy_range(&mut p, &o, 2, 1)?;
    expect_both(&p, &o, &started)?;
    tick_at(&mut p, start + 300)?;
    for (side, offset) in [2, 3].into_iter().enumerate() {
        let mut expected = started.to_vec();
        expected.push(("transferring", offset, true));
        expect_side(&p, &o, side, &expected)?;
    }
    tick_at(&mut p, start + 310)?;
    copy_range(&mut p, &o, 3, 7)?;
    copy_range(&mut p, &o, 10, 1)?;
    let mut milestone = started.to_vec();
    milestone.push(("transferring", 10, true));
    // Crossing 10% supersedes the pending heartbeat and restarts its timer.
    tick_at(&mut p, start + 609)?;
    expect_both(&p, &o, &milestone)?;
    tick_at(&mut p, start + 610)?;
    for (side, offset) in [10, 11].into_iter().enumerate() {
        let mut expected = milestone.clone();
        expected.push(("transferring", offset, true));
        expect_side(&p, &o, side, &expected)?;
    }
    Ok(())
}

#[tokio::test]
async fn direct_file_checkins_wait_at_zero_and_bound_pending_heartbeats() -> Result<()> {
    let (mut p, o) = offered(b"").await?;
    let offered_at: i64 = p.stores[0].db.query_row(
        "SELECT created_at FROM direct_file_checkins WHERE state='offered'",
        [],
        |r| r.get(0),
    )?;
    tick_at(&mut p, offered_at + 299)?;
    expect_both(&p, &o, &[])?;
    tick_at(&mut p, offered_at + 300)?;
    assert_eq!(
        snapshots(&p, 0, &o)?,
        [("offered".into(), 0, false), ("offered".into(), 0, true),]
    );
    assert!(snapshots(&p, 1, &o)?.is_empty());
    begin(&mut p, &o)?;
    let accepted_at: i64 = p.stores[1].db.query_row(
        "SELECT created_at FROM direct_file_checkins WHERE state='accepted'",
        [],
        |r| r.get(0),
    )?;
    let read_ids = |store: &Store| -> Result<Vec<i64>> {
        Ok(store
            .db
            .prepare("SELECT event_id FROM direct_file_checkins ORDER BY event_id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    tick_at(&mut p, accepted_at + 299)?;
    assert_eq!(snapshots(&p, 1, &o)?, [("accepted".into(), 0, false)]);
    tick_at(&mut p, accepted_at + 300)?;
    let ids = read_ids(&p.stores[1])?;
    assert_eq!(ids.len(), 2);
    p.reopen(1);
    for _ in 0..3 {
        p.agent(1, status(&o.id))?;
        tick_at(&mut p, accepted_at + 599)?;
        assert_eq!(read_ids(&p.stores[1])?, ids);
    }
    tick_at(&mut p, accepted_at + 600)?;
    assert_eq!(
        snapshots(&p, 1, &o)?,
        [("accepted".into(), 0, false), ("accepted".into(), 0, true),]
    );
    let later = read_ids(&p.stores[1])?;
    assert_eq!(later[0], ids[0]);
    assert!(later[1] > ids[1]);
    finish(&mut p, &o, 0)?;
    for side in 0..2 {
        let rows = snapshots(&p, side, &o)?;
        assert_eq!(rows.last(), Some(&("complete".into(), 0, false)));
        assert!(!rows.iter().any(|(state, _, _)| state == "transferring"));
    }
    Ok(())
}

#[tokio::test]
async fn direct_file_checkins_ignore_terminal_retries_and_late_ticks() -> Result<()> {
    for terminal in ["cancelled", "failed", "expired"] {
        let (mut p, o) = offered(b"unfinished").await?;
        begin(&mut p, &o)?;
        copy_range(&mut p, &o, 0, 2)?;
        let mut at = now() + 600;
        for attempt in 0..2 {
            match terminal {
                "cancelled" => {
                    p.agent(
                        1,
                        AgentOp::FileTransferCancel {
                            message_id: o.id.clone(),
                        },
                    )?;
                    p.stores[0].direct_file_peer_cancel(&o.receiver, &o.id)?;
                }
                "failed" => {
                    p.stores[0].direct_file_fail(&o.receiver, &o.id, true, "source unavailable")?;
                    p.stores[1].direct_file_fail(
                        &o.sender,
                        &o.id,
                        false,
                        "destination unavailable",
                    )?;
                }
                "expired" => {
                    if attempt == 0 {
                        let a = p.agent(0, status(&o.id))?["expires_at"].as_i64().unwrap();
                        let b = p.agent(1, status(&o.id))?["expires_at"].as_i64().unwrap();
                        at = a.max(b) + 1;
                        advance(&mut p, at)?;
                    }
                    for store in &mut p.stores {
                        store.clean_direct_files()?;
                    }
                }
                _ => unreachable!(),
            }
            if attempt == 0 {
                for side in 0..2 {
                    p.reopen(side);
                }
            }
            tick_at(&mut p, at + i64::from(attempt) * 301)?;
            expect_side(&p, &o, 0, &[("accepted", 0, false), (terminal, 0, false)])?;
            expect_side(
                &p,
                &o,
                1,
                &[
                    ("accepted", 0, false),
                    ("transferring", 2, false),
                    (terminal, 2, false),
                ],
            )?;
        }
    }
    Ok(())
}

fn allow_local_senders(p: &mut Pair) -> Result<()> {
    // Pair's initial permission rules address only its two registered agents.
    let mut policy = p.stores[0].config.policy.clone();
    for permission in [Permission::Enumerate, Permission::Send, Permission::Receive] {
        policy.rules.push(Rule {
            actor: Selector::SameNode,
            peer: Selector::SameNode,
            permission,
            effect: Effect::Allow,
        });
    }
    p.owner(0, OwnerOp::SetPolicy { policy })?;
    p.pump();
    Ok(())
}

// Both native host adapters enumerate pending notices before claiming a single
// input. Discovery, repeated polls and the adapter's final read must leave the
// input eligible until a chat reads it or the host records its submission.
fn pending_before_inbox(pair: &mut Pair, side: usize, offer: &Offer) -> Result<Value> {
    use gent_protocol::wake::{PromptFormat, WakeTarget};
    let listing = pair.owner(
        side,
        OwnerOp::WakePendingAgents {
            after: None,
            include_submitted_replies: false,
        },
    )?;
    assert!(
        listing["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == &pair.agents[side])
    );
    let pending = pair.agent(side, AgentOp::WakePending)?;
    assert_eq!(pair.agent(side, AgentOp::WakePending)?, pending);
    let first = &pending["pending"][0];
    let id = first["message_id"].as_str().unwrap();
    let session = Uuid::new_v4().to_string();
    let target = if side == 0 {
        WakeTarget::Codex { thread_id: session }
    } else {
        WakeTarget::ClaudeCode {
            session_id: session,
        }
    };
    let attempt = Uuid::new_v4().to_string();
    let claim = pair.agent(
        side,
        PromptFormat::negotiate(&pending)
            .for_message(first)
            .claim(id, &attempt, target.clone()),
    )?;
    assert_eq!(claim["may_submit"], true);
    assert_eq!(claim["delivery"]["automatic_reply"], false);
    assert!(
        claim["delivery"]["message"]["text"]
            .as_str()
            .unwrap()
            .contains(&offer.id)
    );
    let read = pair.agent(
        side,
        AgentOp::WakeDirectRead {
            message_id: id.into(),
            attempt_id: attempt,
            target,
        },
    )?;
    assert_eq!(read["eligible"], true);
    assert_eq!(read["delivery"], claim["delivery"]);
    Ok(pending)
}

#[tokio::test]
async fn direct_file_checkins_deliver_plaintext_only_to_each_participating_chat() -> Result<()> {
    let (mut p, o) = offered(&[7; 40]).await?;
    allow_local_senders(&mut p)?;
    let bystander_keys = [config::secret(), config::secret()];
    for (side, credential) in bystander_keys.iter().enumerate() {
        p.stores[side].execute(Request::Agent {
            credential: credential.clone(),
            action: AgentOp::Register {
                name: "bystander".into(),
                provider: "test".into(),
            },
        })?;
    }
    begin(&mut p, &o)?;
    p.agent(
        1,
        AgentOp::Ack {
            message_id: o.id.clone(),
        },
    )?;
    copy_range(&mut p, &o, 0, 10)?;
    copy_range(&mut p, &o, 10, 30)?;
    p.stores[0].direct_file_source(&o.receiver, &o.id, 40)?;
    p.stores[0].direct_file_served(&o.receiver, &o.id, 40, 0)?;
    for store in &mut p.stores {
        store.deliver_direct_file_checkins()?;
    }
    for (side, bystander) in bystander_keys.iter().enumerate() {
        let inbox = |pair: &mut Pair| -> Result<Vec<Message>> {
            let messages: Vec<Message> = serde_json::from_value(pair.agent(side, AgentOp::Inbox)?)?;
            Ok(messages.into_iter().filter(|m| m.id != o.id).collect())
        };
        let pending = pending_before_inbox(&mut p, side, &o)?;
        let notices = inbox(&mut p)?;
        let sender: String = p.stores[side].db.query_row(
            "SELECT id FROM agents WHERE node_id=?1 AND provider='gent-files' AND name='Gent Files'",
            [p.stores[side].local_node_id()], |r| r.get(0),
        )?;
        let ids: Vec<_> = notices.iter().map(|n| &n.id).collect();
        assert_eq!(
            ids.iter().copied().collect::<BTreeSet<_>>().len(),
            ids.len()
        );
        let states = if side == 0 {
            &["offered", "accepted", "transferring", "transferring"][..]
        } else {
            &["accepted", "transferring", "transferring"][..]
        };
        assert_eq!(notices.len(), states.len());
        for (notice, &state) in notices.iter().zip(states) {
            assert_eq!(notice.sender, sender);
            assert_eq!(notice.recipient, p.agents[side]);
            assert!(notice.relay.is_none() && notice.reply_to.is_none());
            assert!(notice.files.is_empty() && notice.attachments.is_empty());
            assert!(notice.text.contains(&o.id) && notice.text.contains("sample.bin"));
            assert!(notice.text.contains(state) && notice.text.contains(["send", "receive"][side]));
            assert!(
                pending["pending"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|msg| msg["message_id"] == notice.id)
            );
        }
        let progress = &notices[notices.len() - 2].text;
        assert!(
            progress.contains("25%") && progress.contains("10/40 bytes"),
            "{progress}"
        );
        let at_size = notices.last().unwrap().text.to_lowercase();
        assert!(
            at_size.contains("100%") && at_size.contains(["receipt", "verif"][side]),
            "{at_size}"
        );
        let reply = AgentOp::Reply {
            message_id: notices[0].id.clone(),
            request_id: Uuid::now_v7().to_string(),
            text: "reply to a local notification".into(),
            files: vec![],
            file_ids: vec![],
        };
        assert!(
            p.agent(side, reply)
                .unwrap_err()
                .to_string()
                .contains("do not accept replies")
        );
        p.reopen(side);
        p.stores[side].direct_file_checkin_tick()?;
        p.stores[side].deliver_direct_file_checkins()?;
        let pending_after_read = p.agent(side, AgentOp::WakePending)?;
        assert!(
            pending_after_read["pending"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| notices.iter().all(|notice| row["message_id"] != notice.id))
        );
        assert_eq!(
            inbox(&mut p)?.iter().map(|n| &n.id).collect::<Vec<_>>(),
            ids
        );
        assert_eq!(
            p.stores[side].execute(Request::Agent {
                credential: bystander.clone(),
                action: AgentOp::Inbox,
            })?,
            json!([])
        );
    }
    // Keep the same local service-messaging rules but withdraw the sender's
    // underlying transfer permission. Even materialized notices become private.
    let mut policy = p.stores[0].config.policy.clone();
    policy.rules.push(Rule {
        actor: Selector::Agent(p.agents[0].clone()),
        peer: Selector::Agent(p.agents[1].clone()),
        permission: Permission::Send,
        effect: Effect::Deny,
    });
    p.owner(0, OwnerOp::SetPolicy { policy })?;
    p.pump();
    for side in 0..2 {
        assert_eq!(p.agent(side, AgentOp::Inbox)?, json!([]));
    }
    Ok(())
}

#[tokio::test]
async fn direct_file_checkins_adopt_an_existing_active_transfer_only_once() -> Result<()> {
    let (mut p, o) = offered(b"partially saved").await?;
    begin(&mut p, &o)?;
    copy_range(&mut p, &o, 0, 4)?;
    p.stores[0].direct_file_fail(&o.receiver, &o.id, true, "source unavailable")?;
    for side in 0..2 {
        // Leave the original transfer in each disposable pre-check-in store.
        p.stores[side].db.execute_batch(
            "DROP TABLE direct_file_checkins; DROP TABLE direct_file_checkin_cursors;",
        )?;
        p.reopen(side);
    }
    assert!(snapshots(&p, 0, &o)?.is_empty());
    expect_side(&p, &o, 1, &[("transferring", 4, false)])?;
    p.reopen(0);
    p.reopen(1);
    assert!(snapshots(&p, 0, &o)?.is_empty());
    expect_side(&p, &o, 1, &[("transferring", 4, false)])
}

#[path = "direct_file_checkin_wake_tests.rs"]
mod wake;
