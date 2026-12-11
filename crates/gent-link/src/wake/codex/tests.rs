use super::*;
use std::os::unix::fs::PermissionsExt;
use tokio::net::UnixListener;

struct Fixture {
    _root: tempfile::TempDir,
    path: PathBuf,
    requests: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Fixture {
    fn new(thread: String, status: &str, direct: bool, response: Value) -> Self {
        let status = status.to_owned();
        Self::respond(move |request| {
            Some(match request["method"].as_str().unwrap() {
                "thread/read" => {
                    json!({"thread":{"id":thread,"status":{"type":status},"canAcceptDirectInput":direct}})
                }
                "turn/start" | "thread/loaded/list" => response.clone(),
                method => panic!("forbidden host operation: {method}"),
            })
        })
    }

    fn respond(reply: impl Fn(&Value) -> Option<Value> + Send + 'static) -> Self {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = root.path().join("host.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let task = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(Message::Text(text))) = stream.next().await {
                    let request: Value = serde_json::from_str(&text).unwrap();
                    seen.lock().unwrap().push(request.clone());
                    let Some(id) = request.get("id") else {
                        continue;
                    };
                    let result = if request["method"] == "initialize" {
                        json!({})
                    } else if let Some(result) = reply(&request) {
                        result
                    } else {
                        break;
                    };
                    if stream
                        .send(Message::Text(
                            json!({"id":id,"result":result}).to_string().into(),
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });
        Self {
            _root: root,
            path,
            requests,
            task,
        }
    }
}

#[tokio::test]
async fn loaded_thread_pages_are_bounded_and_reject_substituted_cursors_and_ids() {
    let thread = uuid::Uuid::now_v7().to_string();
    for (data, next, cursor, valid) in [
        (json!([thread]), json!("page-2"), None, true),
        (json!([]), Value::Null, Some("page-2"), true),
        (json!([thread, thread]), Value::Null, None, false),
        (json!(["not-a-thread"]), Value::Null, None, false),
        (json!([]), json!("page-2"), Some("page-2"), false),
        (json!([]), json!("x".repeat(513)), None, false),
        (json!(vec![thread.clone(); 129]), Value::Null, None, false),
    ] {
        let f = Fixture::new(
            thread.clone(),
            "idle",
            true,
            json!({"data":data,"nextCursor":next}),
        );
        let mut host = Host::connect(&f.path).await.unwrap();
        let result = host.loaded(cursor).await;
        assert_eq!(result.is_ok(), valid);
        let requests = f.requests.lock().unwrap();
        assert_eq!(
            requests.last().unwrap()["params"],
            json!({"limit":128,"cursor":cursor})
        );
    }
}

#[tokio::test]
async fn only_exact_loaded_direct_input_threads_are_eligible() {
    let thread = uuid::Uuid::now_v7().to_string();
    for (status, direct, expected) in [
        ("active", true, true),
        ("idle", true, true),
        ("notLoaded", true, false),
        ("systemError", false, false),
        ("future-status", true, false),
        ("active", false, false),
    ] {
        let f = Fixture::new(thread.clone(), status, direct, json!({}));
        let mut host = Host::connect(&f.path).await.unwrap();
        assert_eq!(host.input_ready(&thread).await.unwrap().is_some(), expected);
        assert!(
            f.requests
                .lock()
                .unwrap()
                .iter()
                .all(|r| r["method"] != "thread/queue/add")
        );
    }
    let f = Fixture::new(uuid::Uuid::now_v7().to_string(), "idle", true, json!({}));
    let mut host = Host::connect(&f.path).await.unwrap();
    assert!(host.input_ready(&thread).await.is_err());
}

#[tokio::test]
async fn ordinary_input_preserves_target_and_never_interrupts_or_changes_settings() {
    let thread = uuid::Uuid::now_v7().to_string();
    let attempt = uuid::Uuid::new_v4().to_string();
    for status in ["active", "idle"] {
        for (id, valid) in [
            (uuid::Uuid::now_v7().to_string(), true),
            ("not-an-id".into(), false),
            (uuid::Uuid::nil().to_string(), false),
        ] {
            let f = Fixture::new(thread.clone(), status, true, json!({"turn":{"id":id}}));
            let mut host = Host::connect(&f.path).await.unwrap();
            assert!(host.input_ready(&thread).await.unwrap().is_some());
            let result = host
                .submit(&thread, &attempt, "exact forwarded text\n")
                .await;
            assert_eq!(result.is_ok(), valid);
            let requests = f.requests.lock().unwrap();
            let submitted: Vec<_> = requests
                .iter()
                .filter(|r| r["method"] == "turn/start")
                .collect();
            assert_eq!(submitted.len(), 1);
            assert_eq!(
                submitted[0]["params"],
                json!({"threadId":thread,"clientUserMessageId":attempt,
                "input":[{"type":"text","text":"exact forwarded text\n"}]})
            );
            assert!(requests.iter().all(|r| matches!(
                r["method"].as_str(),
                Some("initialize" | "initialized" | "thread/read" | "turn/start")
            )));
        }
    }
}

#[tokio::test]
async fn socket_permissions_and_owner_directory_are_required_before_handshake() {
    let f = Fixture::new(uuid::Uuid::now_v7().to_string(), "idle", true, json!({}));
    std::fs::set_permissions(&f.path, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(Host::connect(&f.path).await.is_err());
    std::fs::set_permissions(&f.path, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::set_permissions(
        f.path.parent().unwrap(),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(Host::connect(&f.path).await.is_err());
    assert!(f.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn server_approval_requests_are_never_answered() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = root.path().join("host.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = stream.next().await;
        stream
            .send(Message::Text(
                json!({"id":1,"method":"item/commandExecution/requestApproval","params":{}})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        // The connection must close without approving or returning tool input.
        assert!(!matches!(stream.next().await, Some(Ok(Message::Text(_)))));
    });
    assert!(Host::connect(&path).await.is_err());
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}

mod babysit;

#[tokio::test]
async fn wake_diagnostic_reads_only_metadata_for_the_callers_exact_thread() {
    let thread = uuid::Uuid::now_v7().to_string();
    let other = uuid::Uuid::now_v7().to_string();
    for (id, status, direct, expected) in [
        (&thread, "idle", true, "ready"),
        (&thread, "active", true, "ready"),
        (&thread, "notLoaded", true, "thread_not_loaded"),
        (&thread, "idle", false, "direct_input_unavailable"),
        (&thread, "systemError", true, "thread_unverified"),
        (&other, "active", true, "thread_unverified"),
    ] {
        let reply = json!({"thread":{"id":id,"status":{"type":status},
            "canAcceptDirectInput":direct,"preview":"private host text"}});
        let f = Fixture::respond(move |_| Some(reply.clone()));
        let report = diagnose_thread(f._root.path(), Some(&f.path), &thread).await;
        assert_eq!(report["state"], expected);
        assert_eq!(report["thread_id"], thread);
        assert!(!report.to_string().contains("private host text"));
        assert!(!report.to_string().contains(&other));
        if status == "notLoaded" {
            assert!(
                report["guidance"]
                    .as_str()
                    .unwrap()
                    .contains("codex resume")
            );
        }
        let calls = f.requests.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .map(|c| c["method"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["initialize", "initialized", "thread/read"]
        );
        assert_eq!(
            calls[2]["params"],
            json!({"threadId":thread,"includeTurns":false})
        );
    }
}

#[tokio::test]
async fn wake_diagnostic_reports_standalone_eligibility_only_for_the_bound_cli() {
    let thread = uuid::Uuid::now_v7().to_string();
    let other = uuid::Uuid::now_v7().to_string();
    for (id, source, ephemeral, managed, expected, checks) in [
        (&thread, "cli", false, true, "eligible_unverified", 1),
        (&thread, "cli", false, false, "thread_not_loaded", 1),
        (&thread, "cli", true, true, "thread_not_loaded", 0),
        (&thread, "vscode", false, true, "thread_not_loaded", 0),
        (&other, "cli", false, true, "thread_unverified", 0),
    ] {
        let reply = json!({"thread":{"id":id,"source":source,"ephemeral":ephemeral,
            "status":{"type":"notLoaded"},"canAcceptDirectInput":false}});
        let f = Fixture::respond(move |_| Some(reply.clone()));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let checked = calls.clone();
        let report = diagnostic::diagnose(Some(&f.path), &thread, move |_| {
            checked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            managed
        })
        .await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), checks);
        assert_eq!(report["state"], expected);
        assert_eq!(report["thread_id"], thread);
        if expected == "eligible_unverified" {
            assert_eq!(report["route"], "standalone_queue");
            let guidance = report["guidance"].as_str().unwrap();
            assert!(guidance.contains("Leave this Codex CLI chat open"));
            assert!(!guidance.contains("gent_inbox") && !guidance.contains("resume"));
        } else {
            assert!(report.get("route").is_none());
        }
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2]["method"], "thread/read");
        assert_eq!(
            requests[2]["params"],
            json!({"threadId":thread,"includeTurns":false})
        );
    }
}

#[tokio::test]
async fn wake_diagnostic_handles_missing_or_stalled_socket_and_opaque_thread_ids() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = root.path().join("server.sock");
    let thread = uuid::Uuid::now_v7().to_string();
    assert_eq!(
        diagnose_thread(root.path(), None, &thread).await["state"],
        "socket_not_configured"
    );
    assert_eq!(
        diagnose_thread(root.path(), Some(&socket), &thread).await["state"],
        "socket_unavailable"
    );
    let opaque = diagnose_thread(root.path(), Some(&socket), "private-opaque-id").await;
    assert_eq!(opaque["state"], "thread_id_unavailable");
    assert!(!opaque.to_string().contains("private-opaque-id"));
    let managed = || diagnostic::diagnose(Some(&socket), &thread, |_| true);
    let absent = managed().await;
    assert_eq!(absent["state"], "eligible_unverified");
    assert_eq!(absent["route"], "standalone_queue");
    assert!(!socket.exists());
    // Refused connections also qualify, but an unsafe or unresponsive
    // endpoint must never be treated as an absent managed server.
    drop(UnixListener::bind(&socket).unwrap());
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(managed().await["state"], "eligible_unverified");
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(managed().await["state"], "socket_unavailable");
    std::fs::remove_file(&socket).unwrap();
    let _stalled = UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(3), managed())
        .await
        .expect("whole probe must respect its deadline");
    assert_eq!(report["state"], "probe_timed_out");
}

#[tokio::test]
async fn system_error_needs_a_recognized_latest_terminal_failure_and_empty_queue() -> Result<()> {
    for case in [
        "eligible",
        "no head",
        "two heads",
        "interrupted",
        "unrecognized",
        "misaligned",
        "queued",
        "next queue page",
        "bad clock",
        "bad id",
        "active flag",
        "not ready",
    ] {
        let thread = uuid::Uuid::new_v4().to_string();
        let target = thread.clone();
        let turn = uuid::Uuid::new_v4();
        let fixture = Fixture::respond(move |request| {
            let params = &request["params"];
            assert_eq!(params["threadId"], target);
            Some(match request["method"].as_str().unwrap() {
                "thread/read" => {
                    let mut state = json!({"type":"systemError"});
                    if case == "active flag" {
                        state["activeFlags"] = json!(["waitingOnApproval"]);
                    }
                    json!({"thread":{"id":target,"canAcceptDirectInput":case!="not ready","status":state}})
                }
                "thread/turns/list" => {
                    assert_eq!(
                        *params,
                        json!({"threadId":target,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"})
                    );
                    let mut head = json!({"id":turn,"startedAt":42,"completedAt":43,"status":"failed",
                        "error":{"message":"capacity","codexErrorInfo":"serverOverloaded"}});
                    match case {
                        "interrupted" => head["status"] = json!("interrupted"),
                        "bad clock" => head["completedAt"] = json!(41),
                        "bad id" => head["id"] = json!("invalid"),
                        "unrecognized" => {
                            head["error"] = json!({"message":"fixture","codexErrorInfo":"other"})
                        }
                        "misaligned" => head["error"]["misalignment"] = json!({"type":"policy"}),
                        _ => {}
                    }
                    match case {
                        "no head" => json!({"data":[]}),
                        "two heads" => json!({"data":[head,head]}),
                        _ => json!({"data":[head]}),
                    }
                }
                "thread/queue/list" => match case {
                    "queued" => json!({"data":[{}]}),
                    "next queue page" => json!({"data":[],"nextCursor":"next"}),
                    _ => json!({"data":[],"nextCursor":null}),
                },
                other => panic!("unexpected call {other}"),
            })
        });
        let mut host = Host::connect(&fixture.path).await?;
        assert_eq!(
            matches!(host.input_ready(&thread).await?, Some(InputReady::ProviderFailure{turn:id,..}) if id==turn),
            case == "eligible",
            "{case}"
        );
    }
    Ok(())
}
