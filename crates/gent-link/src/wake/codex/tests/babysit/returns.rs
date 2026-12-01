//! Submit while attached, then recover the persisted native result after detach.
use super::*;
use gent_protocol::{Effect, OwnerOp, Permission, Policy, Rule, Selector};
use std::sync::atomic::{AtomicBool, Ordering};

#[tokio::test]
async fn detached_submitted_relay_collects_only_the_proven_native_final() -> Result<()> {
    exercise(History::Complete).await?;
    exercise(History::InProgress).await
}

#[tokio::test]
async fn detached_collection_requires_complete_unambiguous_input_evidence() -> Result<()> {
    for case in [
        History::NoUser,
        History::SummaryOnly,
        History::ChangedText,
        History::Mixed,
        History::ForeignTail,
        History::CursorCycle,
    ] {
        exercise(case).await?;
    }
    Ok(())
}

#[tokio::test]
async fn attached_coordinator_still_collects_old_queue_submissions_by_input() -> Result<()> {
    exercise(History::LegacyQueue).await
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum History {
    Complete,
    InProgress,
    NoUser,
    SummaryOnly,
    LegacyQueue,
    ChangedText,
    Mixed,
    ForeignTail,
    CursorCycle,
}

async fn exercise(case: History) -> Result<()> {
    let node = Node::start().await?;
    let thread = Uuid::now_v7().to_string();
    let target = thread.clone();
    let turn = Uuid::now_v7();
    let submission = if case == History::LegacyQueue {
        Uuid::now_v7()
    } else {
        turn
    };
    let terminal = Arc::new(AtomicBool::new(case != History::InProgress));
    let finished = terminal.clone();
    let input = Mutex::new(Value::Null);
    let host = Fixture::respond(move |req| {
        let p = &req["params"];

        if req["method"] != "thread/loaded/list" {
            assert_eq!(p["threadId"], target);
        }
        Some(match req["method"].as_str().unwrap() {
            "thread/loaded/list" => json!({"data":[target]}),
            "thread/read" => {
                json!({"thread":{"id":target,"status":{"type":"idle"},"canAcceptDirectInput":true}})
            }
            "turn/start" => {
                *input.lock().unwrap() = json!({"type":"userMessage","id":"input","clientId":p["clientUserMessageId"],"content":p["input"]});
                json!({"turn":{"id":submission}})
            }
            "thread/turns/list" if p["itemsView"] == "full" => {
                assert_eq!(case, History::LegacyQueue);
                json!({"data":[{"id":turn,"items":[input.lock().unwrap().clone(),
                    {"type":"agentMessage","phase":"final_answer","text":"fixture return"}],"status":"completed"}]})
            }
            "thread/turns/list" => {
                assert_eq!(p["itemsView"], "notLoaded");
                assert_eq!(p["sortDirection"], "desc");
                // More recent metadata-only turns exceed the old 2,048-turn window.
                let offset = p["cursor"]
                    .as_str()
                    .map(|s| s.parse::<usize>().unwrap())
                    .unwrap_or(0);
                let limit = p["limit"].as_u64().unwrap() as usize;
                if case == History::Complete && offset < 2048 {
                    json!({"data":(offset..offset+limit).map(|n| json!({"id":Uuid::from_u128((n+1) as u128),"status":"completed","itemsView":"notLoaded","items":[]})).collect::<Vec<_>>(),"nextCursor":(offset+limit).to_string()})
                } else if case == History::SummaryOnly {
                    json!({"data":[{"id":turn,"itemsView":"summary","status":"completed",
                        "items":[input.lock().unwrap().clone(),{"type":"agentMessage","phase":"final_answer","text":"summary"}]}]})
                } else {
                    json!({"data":[{"id":turn,"itemsView":"notLoaded","items":[],"status":if finished.load(Ordering::SeqCst) {"completed"}else{"inProgress"}}]})
                }
            }
            "thread/items/list" => {
                assert_eq!(p["turnId"], json!(turn));
                assert_eq!(p["sortDirection"], "asc");
                if p["cursor"].is_null() {
                    let mut user = input.lock().unwrap().clone();
                    if case == History::ChangedText {
                        user["content"][0]["text"] = json!("different");
                    }
                    let mut entries = if matches!(case, History::NoUser | History::SummaryOnly) {
                        (1..=12).map(|n| json!({"turnId":turn,"item":{"id":n.to_string(),"type":"plan","text":"fixture"}})).collect::<Vec<_>>()
                    } else {
                        vec![json!({"turnId":turn,"item":user})]
                    };
                    entries.push(json!({"turnId":turn,"item":{"id":"answer","type":"agentMessage","phase":"final_answer","text":"fixture return"}}));
                    json!({"data":entries,"nextCursor":"tail"})
                } else {
                    assert_eq!(p["cursor"], "tail");
                    let item = if case == History::Mixed {
                        json!({"id":"other","type":"userMessage","content":[]})
                    } else {
                        json!({"id":"plan","type":"plan","text":"fixture"})
                    };
                    json!({"data":[{"turnId":if case == History::ForeignTail {Uuid::nil()} else {turn},"item":item}],
                        "nextCursor":(case == History::CursorCycle).then_some("tail")})
                }
            }
            other => panic!("unexpected host call {other}"),
        })
    });
    scheduler::install(&node, &node.root.path().join("managed"), &host.path)?;
    let (_binding, registry, recipient) = node.register(&host.path, &thread).await?;
    let lease = registry.coordinator()?.unwrap();
    let sender = config::secret();
    agent(
        &node.home,
        &sender,
        AgentOp::Register {
            name: "fixture sender".into(),
            provider: "test".into(),
        },
    )
    .await?;
    crate::owner(
        &node.home,
        OwnerOp::SetPolicy {
            policy: Policy {
                rules: [Permission::Enumerate, Permission::Send, Permission::Receive]
                    .map(|permission| Rule {
                        actor: Selector::All,
                        peer: Selector::All,
                        permission,
                        effect: Effect::Allow,
                    })
                    .into(),
                ..Default::default()
            },
        },
    )
    .await?;
    let sent = agent(
        &node.home,
        &sender,
        AgentOp::RequestReply {
            recipient,
            request_id: Uuid::now_v7().to_string(),
            text: "fixture request".into(),
            files: vec![],
            file_ids: vec![],
        },
    )
    .await?;
    let message = sent["message_id"].as_str().unwrap();
    let record = || {
        crate::owner(
            &node.home,
            OwnerOp::WakeShow {
                message_id: message.into(),
            },
        )
    };
    sweep(&node.home, &registry, &mut None, Sweep::WakeOnly).await?;
    assert_eq!(record().await?["submission_id"], json!(submission));
    let mut pending = crate::integration::pending::Pending::default();
    let host_calls = || host.requests.lock().unwrap().len();
    let calls = host_calls();
    pending.tick(&node.home).await?;
    assert_eq!(host_calls(), calls, "attached coordinator owns collection");
    if case == History::LegacyQueue {
        sweep(&node.home, &registry, &mut None, Sweep::WakeOnly).await?;
        assert_eq!(record().await?["direct"]["turn_id"], json!(turn));
    } else {
        drop(lease);

        let pass = pending.tick(&node.home).await;
        assert!(
            host_calls() > calls,
            "submitted relay disappeared from detached catch-up"
        );
        assert_eq!(
            pass.is_err(),
            matches!(case, History::ForeignTail | History::CursorCycle),
            "{case:?}"
        );
        let journal = record().await?;
        assert_eq!(
            journal["inbox_seen_at"].is_i64(),
            matches!(
                case,
                History::Complete | History::InProgress | History::Mixed
            ),
            "{case:?}"
        );
        assert_eq!(journal["direct"]["finished"], case == History::Complete);
        if case == History::InProgress {
            terminal.store(true, Ordering::SeqCst);
            pending.tick(&node.home).await?;
            assert_eq!(record().await?["direct"]["finished"], true);
        }
        if matches!(case, History::Complete | History::InProgress) {
            let calls = host_calls();
            pending.tick(&node.home).await?;
            assert_eq!(
                host_calls(),
                calls,
                "completed request still scheduled host reads"
            );
        }
    }
    let status = agent(
        &node.home,
        &sender,
        AgentOp::RelayTurnStatus {
            turn_id: message.into(),
            after_message_id: None,
        },
    )
    .await?;
    let replies = status["responses"].as_array().unwrap();
    if matches!(
        case,
        History::Complete | History::InProgress | History::LegacyQueue
    ) {
        assert_eq!(status["state"], "completed");
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0]["text"], "fixture return");
    } else {
        assert!(replies.is_empty(), "{case:?}");
        assert!(status["final_message_id"].is_null());
    }
    assert_eq!(
        host.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|req| req["method"] == "turn/start")
            .count(),
        1
    );
    Ok(())
}
