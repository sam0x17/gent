use super::*;
use gent_protocol::{Effect, OwnerOp, Permission, Policy, Rule, Selector};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn metadata(thread: &str) -> Value {
    json!({"id":thread, "source":"cli", "ephemeral":false, "status":{"type":"notLoaded"},
        "canAcceptDirectInput":null})
}

async fn bind_terminal(
    node: &Node,
    fixture: &Fixture,
    thread: &str,
) -> Result<(Bindings, Registry, String)> {
    let profile = node.root.path().join("profile");
    let socket = profile.join("app-server-control/app-server-control.sock");
    config::private_dir(socket.parent().unwrap())?;
    std::os::unix::fs::symlink(&fixture.path, &socket)?;
    scheduler::install(node, &profile, &socket)?;
    node.register(&socket, thread).await
}

async fn terminal_pass(node: &Node, registry: &Registry, thread: &str, key: &str) -> Result<()> {
    // The socket fixture stands in for the CLI parent. Re-read the actual
    // managed installation at the same points as the native process check.
    let route = Route::Standalone(|home, socket| {
        crate::integration::runtime::terminal_profile(home, socket).is_ok()
    });
    dispatch_input(&node.home, registry, thread, key, route).await
}

async fn relay_request(node: &Node, recipient: String) -> Result<(String, String)> {
    let sender = config::secret();
    agent(
        &node.home,
        &sender,
        AgentOp::Register {
            name: "sender".into(),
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
            text: "Standalone fixture request.".into(),
            files: vec![],
            file_ids: vec![],
        },
    )
    .await?;
    Ok((sender, sent["message_id"].as_str().unwrap().into()))
}

#[tokio::test]
async fn metadata_and_queue_support_gate_the_claim() -> Result<()> {
    let node = Node::start().await?;
    let thread = Uuid::now_v7().to_string();
    let current = Arc::new(Mutex::new(metadata(&thread)));
    let state = current.clone();
    let target = thread.clone();
    let fixture = Fixture::respond(move |req| {
        Some(match req["method"].as_str().unwrap() {
            "thread/read" => {
                assert_eq!(
                    req["params"],
                    json!({"threadId":target, "includeTurns":false})
                );
                json!({"thread":state.lock().unwrap().clone()})
            }
            "thread/queue/list" => {
                assert_eq!(req["params"], json!({"threadId":target, "limit":1}));
                json!({})
            }
            other => panic!("unexpected {other}"),
        })
    });
    let (_binding, registry, recipient) = bind_terminal(&node, &fixture, &thread).await?;
    let key = registry.credential(&thread)?.unwrap();
    let dispatch = || dispatch_standalone(&node.home, &registry, &thread, &key);
    dispatch().await?;
    assert!(fixture.requests.lock().unwrap().is_empty());
    let (_, message) = relay_request(&node, recipient).await?;
    for (key, value) in [
        ("status", json!({"type":"idle"})),
        ("status", json!({"type":"active"})),
        ("status", json!({"type":"systemError"})),
        ("source", json!("exec")),
        ("source", json!("vscode")),
        ("source", json!({"subAgent":"review"})),
        ("source", Value::Null),
        ("ephemeral", json!(true)),
        ("ephemeral", Value::Null),
        ("id", json!(Uuid::now_v7())),
    ] {
        let mut meta = metadata(&thread);
        meta[key] = value;
        *current.lock().unwrap() = meta;
        assert_eq!(dispatch().await.is_err(), key == "id");
    }
    assert!(
        !fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "thread/queue/list")
    );
    *current.lock().unwrap() = metadata(&thread);
    assert!(dispatch().await.is_err(), "missing queue list data");
    let pending = agent(&node.home, &key, AgentOp::WakePending).await?;
    assert_eq!(pending["pending"][0]["message_id"], message);
    Ok(())
}

#[tokio::test]
async fn overlapping_dispatches_enqueue_once_and_collect_the_isolated_turn() -> Result<()> {
    let node = Node::start().await?;
    let thread = Uuid::now_v7().to_string();
    let target = thread.clone();
    let loaded = Arc::new(AtomicBool::new(false));
    let attached = loaded.clone();
    let drained = Arc::new(AtomicBool::new(false));
    let visible = drained.clone();
    let turn = Uuid::now_v7();
    let queued = Uuid::now_v7();
    let input = Mutex::new(Value::Null);
    let fixture = Fixture::respond(move |req| {
        let p = &req["params"];
        assert_eq!(p["threadId"], target);
        Some(match req["method"].as_str().unwrap() {
            "thread/read" => {
                let mut meta = metadata(&target);
                if attached.load(Ordering::Relaxed) {
                    meta["status"] = json!({"type":"active"});
                    meta["canAcceptDirectInput"] = json!(true);
                }
                json!({"thread":meta})
            }
            "thread/queue/list" => json!({"data":[{"id":Uuid::now_v7()}], "nextCursor":"more"}),
            "thread/queue/add" => {
                let attempt = &p["clientUserMessageId"];
                let text = p["input"][0]["text"].as_str().unwrap();
                assert!(text.contains("Standalone fixture request."));
                assert_eq!(
                    *p,
                    json!({"threadId":target,"clientUserMessageId":attempt,
                    "input":[{"type":"text","text":text}]})
                );
                *input.lock().unwrap() =
                    json!({"type":"userMessage","clientId":attempt,"content":p["input"]});
                json!({"queuedSubmission":{"id":queued,"clientUserMessageId":attempt,
                    "input":[{"type":"text","text":text,"text_elements":[]}]}})
            }
            "thread/turns/list" => {
                assert!(
                    !attached.load(Ordering::Relaxed),
                    "standalone worker scanned a loaded chat"
                );
                if !visible.load(Ordering::Relaxed) {
                    json!({"data":[]})
                } else if p["itemsView"] == "full" {
                    json!({"data":[{"id":turn,"status":"completed","itemsView":"full","items":[
                        input.lock().unwrap().clone(),
                        {"type":"agentMessage","phase":"final_answer","text":"Standalone fixture answer."}
                    ]}]})
                } else {
                    json!({"data":[{"id":turn,"itemsView":"notLoaded"}]})
                }
            }
            other => panic!("unexpected {other}"),
        })
    });
    let (_binding, registry, recipient) = bind_terminal(&node, &fixture, &thread).await?;
    let key = registry.credential(&thread)?.unwrap();
    let (sender, message) = relay_request(&node, recipient).await?;
    let dispatch = || terminal_pass(&node, &registry, &thread, &key);
    tokio::try_join!(dispatch(), dispatch())?;
    let record = || {
        crate::owner(
            &node.home,
            OwnerOp::WakeShow {
                message_id: message.clone(),
            },
        )
    };
    let journal = record().await?;
    assert_eq!(journal["submission_id"], json!(queued));
    {
        let requests = fixture.requests.lock().unwrap();
        let adds: Vec<_> = requests
            .iter()
            .filter(|r| r["method"] == "thread/queue/add")
            .collect();
        assert_eq!(adds.len(), 1);
        assert_eq!(
            adds[0]["params"]["clientUserMessageId"],
            journal["attempt_id"]
        );
    }
    loaded.store(true, Ordering::Relaxed);
    dispatch().await?;
    assert!(record().await?["inbox_seen_at"].is_null());
    loaded.store(false, Ordering::Relaxed);
    dispatch().await?;
    assert!(record().await?["inbox_seen_at"].is_null());
    drained.store(true, Ordering::Relaxed);
    dispatch().await?;
    assert_eq!(record().await?["direct"]["turn_id"], json!(turn));
    let calls = fixture.requests.lock().unwrap().len();
    dispatch().await?;
    assert_eq!(fixture.requests.lock().unwrap().len(), calls);
    let status = agent(
        &node.home,
        &sender,
        AgentOp::RelayTurnStatus {
            turn_id: message,
            after_message_id: None,
        },
    )
    .await?;
    assert_eq!(status["responses"].as_array().unwrap().len(), 1);
    assert_eq!(status["responses"][0]["text"], "Standalone fixture answer.");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoked_permission_after_claim_blocks_the_queue_write() -> Result<()> {
    let node = Node::start().await?;
    let home = node.home.clone();
    let thread = Uuid::now_v7().to_string();
    let target = thread.clone();
    let reads = AtomicUsize::new(0);
    let host = Fixture::respond(move |req| {
        assert_eq!(req["params"]["threadId"], target);
        Some(match req["method"].as_str().unwrap() {
            "thread/queue/list" => json!({"data":[]}),
            "thread/read" => {
                if reads.fetch_add(1, Ordering::Relaxed) == 1 {
                    let policy = Policy {
                        rules: vec![Rule {
                            actor: Selector::All,
                            peer: Selector::All,
                            permission: Permission::Receive,
                            effect: Effect::Deny,
                        }],
                        ..Default::default()
                    };
                    tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current()
                            .block_on(crate::owner(&home, OwnerOp::SetPolicy { policy }))
                            .unwrap()
                    });
                }
                json!({"thread":metadata(&target)})
            }
            other => panic!("unexpected {other}"),
        })
    });
    let (_binding, registry, recipient) = bind_terminal(&node, &host, &thread).await?;
    let key = registry.credential(&thread)?.unwrap();
    let (_, message) = relay_request(&node, recipient).await?;
    terminal_pass(&node, &registry, &thread, &key).await?;
    let journal = crate::owner(
        &node.home,
        OwnerOp::WakeShow {
            message_id: message,
        },
    )
    .await?;
    assert_eq!(journal["state"], "uncertain");
    assert!(journal["submission_id"].is_null());
    Ok(())
}

#[tokio::test]
async fn changed_target_and_uncertain_queue_receipts_never_resubmit() -> Result<()> {
    for case in [
        "became loaded",
        "installation removed",
        "lost response",
        "bad id",
        "nil id",
        "wrong attempt",
        "changed text",
    ] {
        let node = Node::start().await?;
        let thread = Uuid::now_v7().to_string();
        let target = thread.clone();
        let reads = AtomicUsize::new(0);
        let settings = node.root.path().join("profile/config.toml");
        let fixture = Fixture::respond(move |req| {
            let p = &req["params"];
            assert_eq!(p["threadId"], target);
            Some(match req["method"].as_str().unwrap() {
                "thread/read" => {
                    let mut meta = metadata(&target);
                    if reads.fetch_add(1, Ordering::Relaxed) == 1 {
                        if case == "became loaded" {
                            meta["status"] = json!({"type":"idle"});
                            meta["canAcceptDirectInput"] = json!(true);
                        } else if case == "installation removed" {
                            std::fs::remove_file(&settings).unwrap();
                        }
                    }
                    json!({"thread":meta})
                }
                "thread/queue/list" | "thread/turns/list" => json!({"data":[]}),
                "thread/queue/add" => {
                    let mut queued = json!({"id":Uuid::now_v7(),"clientUserMessageId":p["clientUserMessageId"],"input":p["input"]});
                    match case {
                        "lost response" => return None,
                        "bad id" => queued["id"] = json!("garbled"),
                        "nil id" => queued["id"] = json!(Uuid::nil()),
                        "wrong attempt" => queued["clientUserMessageId"] = json!(Uuid::new_v4()),
                        "changed text" => queued["input"][0]["text"] = json!("different"),
                        _ => panic!("queued after eligibility changed"),
                    }
                    json!({"queuedSubmission":queued})
                }
                other => panic!("unexpected {other}"),
            })
        });
        let (_binding, registry, recipient) = bind_terminal(&node, &fixture, &thread).await?;
        let key = registry.credential(&thread)?.unwrap();
        let (_, message) = relay_request(&node, recipient).await?;
        let run = || terminal_pass(&node, &registry, &thread, &key);
        let wrote = !matches!(case, "became loaded" | "installation removed");
        assert_eq!(run().await.is_err(), wrote, "{case}");
        run().await?;
        let journal = crate::owner(
            &node.home,
            OwnerOp::WakeShow {
                message_id: message,
            },
        )
        .await?;
        assert_eq!(journal["state"], "uncertain", "{case}");
        assert!(journal["submission_id"].is_null());
        assert_eq!(
            fixture
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r["method"] == "thread/queue/add")
                .count(),
            usize::from(wrote),
            "{case}"
        );
    }
    Ok(())
}
