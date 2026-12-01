use super::*;
use gent_protocol::{Request as Rpc, Response};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

const LOCAL: &str = "00000000-0000-4000-8000-000000000001";
const REMOTE: &str = "00000000-0000-4000-8000-000000000002";
const AGENT: &str = "00000000-0000-4000-8000-000000000003";

fn nodes() -> Value {
    json!([
        {"id":LOCAL, "name":"Laptop", "status":"local"},
        {"id":REMOTE, "name":"Worker", "status":"unknown"},
        {"id":"connector", "name":"Hosted", "status":"connected", "hosted_by":REMOTE}
    ])
}

fn agents() -> Value {
    let entry = |id, node, provider, retired, revoked| {
        json!({"id":id,"node_id":node,"name":"Review","provider":provider,
        "last_seen":0,"revoked":revoked,"retired":retired})
    };
    json!([
        entry(AGENT, REMOTE, "codex", false, false),
        entry("claude", REMOTE, "claude-code", false, false),
        entry("generic", REMOTE, "other", false, false),
        entry("service1", REMOTE, "scheduler", false, false),
        entry("service2", REMOTE, "desktop", false, false),
        entry("gone", REMOTE, "codex", true, false),
        entry("revoked", REMOTE, "codex", false, true),
        entry("local-chat", LOCAL, "codex", false, false)
    ])
}

type Step = (Value, Response);

fn directories() -> Vec<Step> {
    vec![
        (json!({"op":"nodes"}), Response::Ok(nodes())),
        (json!({"op":"agents"}), Response::Ok(agents())),
    ]
}

fn listing(node: Option<&str>, after: Option<&str>, response: Response) -> Step {
    (
        json!({"op":"wake_triggers","node":node,"after":after}),
        response,
    )
}

// Exercise the production owner key, socket framing, operation decoding and pagination.
async fn run(command: Value, steps: Vec<Step>) -> Value {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("node");
    let owner_key = gent_daemon::config::binding(&path.join("owner.key")).unwrap();
    let listener = UnixListener::bind(path.join("daemon.sock")).unwrap();
    let serve = async {
        for (expected, reply) in steps {
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let Rpc::Owner { credential, action } = serde_json::from_str(&line).unwrap() else {
                panic!("expected owner operation")
            };
            assert!(credential == owner_key, "owner credential mismatch");
            assert_eq!(json!(action), expected);
            let mut bytes = serde_json::to_vec(&reply).unwrap();
            bytes.push(b'\n');
            reader.get_mut().write_all(&bytes).await.unwrap();
        }
        drop(listener);
    };
    let command: Request = serde_json::from_value(command).unwrap();
    let (_, reply) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(serve, command.respond(&path))
    })
    .await
    .unwrap();
    reply
}

#[tokio::test]
async fn selected_machine_reads_all_pages_before_publishing() {
    let mut steps = directories();
    let first: Vec<_> = (0..32)
        .map(|n| json!({"name":format!("job-{n}")}))
        .collect();
    steps.push(listing(
        Some(REMOTE),
        None,
        Response::Ok(json!({"jobs":first,"next":"opaque/31"})),
    ));
    steps.push(listing(
        Some(REMOTE),
        Some("opaque/31"),
        Response::Ok(json!({"jobs":[{"name":"last","agent":"service1"}],"next":null})),
    ));
    let reply = run(json!({"op":"triggers","node":REMOTE}), steps).await;
    assert_eq!(reply["node"], REMOTE);
    assert_eq!(reply["machines"].as_array().unwrap().len(), 2);
    let chats = reply["chats"].as_array().unwrap();
    assert_eq!(chats.len(), 3);
    for (id, fresh) in [(AGENT, true), ("claude", true), ("generic", false)] {
        assert_eq!(
            chats.iter().find(|c| c["id"] == id).unwrap()["supports_new_chat"],
            fresh
        );
    }
    assert_eq!(reply["jobs"].as_array().unwrap().len(), 33);
    assert_eq!(reply["jobs"][32]["name"], "last");
}

#[tokio::test]
async fn incomplete_listing_and_directory_failure_are_distinct_from_empty() {
    let mut steps = directories();
    steps.push(listing(
        None,
        None,
        Response::Ok(json!({"jobs":[],"next":null})),
    ));
    let reply = run(json!({"op":"triggers"}), steps).await;
    assert_eq!(reply["node"], LOCAL);
    assert_eq!(reply["jobs"], json!([]));
    assert!(reply.get("error").is_none());

    for end in [
        Response::Error("host offline".into()),
        Response::Ok(json!({"jobs":[],"next":"same"})),
    ] {
        let mut steps = directories();
        steps.push(listing(
            Some(REMOTE),
            None,
            Response::Ok(json!({"jobs":[{"name":"partial"}],"next":"same"})),
        ));
        steps.push(listing(Some(REMOTE), Some("same"), end));
        let reply = run(json!({"op":"triggers","node":REMOTE}), steps).await;
        assert!(reply["error"].is_string());
        assert!(reply.get("jobs").is_none());
        assert_eq!(reply["node"], REMOTE);
        assert!(reply["machines"].is_array());
    }
    let reply = run(
        json!({"op":"triggers"}),
        vec![(
            json!({"op":"nodes"}),
            Response::Error("daemon offline".into()),
        )],
    )
    .await;
    assert_eq!(reply["error"], "daemon offline");
    assert!(reply.get("machines").is_none());
}

#[tokio::test]
async fn mutations_keep_the_registered_owner_and_reload_the_selected_host() {
    let set = json!({"op":"set_wake_trigger","agent":AGENT,"name":"review","prompt":"Review results.",
        "schedule":{"kind":"cron","expression":"0 9 * * MON","timezone":"America/New_York"},"action":{"kind":"new_chat","context":"Weekly report"}});
    let remove = json!({"op":"remove_wake_trigger","agent":AGENT,"name":"review"});
    for (op, result) in [
        (set.clone(), Response::Ok(json!({}))),
        (remove.clone(), Response::Ok(json!({"removed":true}))),
        (set, Response::Error("unknown IANA timezone".into())),
    ] {
        let mut steps = directories();
        let failed = matches!(result, Response::Error(_));
        steps.push((op.clone(), result));
        steps.push(listing(
            Some(REMOTE),
            None,
            Response::Ok(json!({"jobs":[],"next":null})),
        ));
        let mut command = op;
        command["node"] = REMOTE.into();
        let reply = run(command, steps).await;
        assert_eq!(reply["jobs"], json!([]));
        if failed {
            assert_eq!(reply["operation_error"], "unknown IANA timezone");
            assert!(reply.get("notice").is_none());
        } else {
            assert!(reply["notice"].is_string());
        }
    }
    let mut wrong = remove;
    wrong["node"] = LOCAL.into();
    let reply = run(wrong, directories()).await;
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("no longer registered")
    );
    let reply = run(
        json!({"op":"triggers","node":"connector"}),
        vec![(json!({"op":"nodes"}), Response::Ok(nodes()))],
    )
    .await;
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("no longer enrolled")
    );
}

#[tokio::test]
async fn unsupported_registrations_can_remove_existing_jobs() {
    for (agent, kind) in [
        ("service1", "wake_chat"),
        ("service2", "new_chat"),
        ("generic", "new_chat"),
    ] {
        let command = json!({"op":"set_wake_trigger","node":REMOTE,"agent":agent,"name":"existing","prompt":"Review.",
            "schedule":{"kind":"interval","seconds":90},"action":{"kind":kind}});
        let reply = run(command, directories()).await;
        assert!(reply["error"].is_string());
        let mut remove = json!({"op":"remove_wake_trigger","agent":agent,"name":"existing"});
        let mut steps = directories();
        steps.push((remove.clone(), Response::Ok(json!({"removed":true}))));
        steps.push(listing(
            Some(REMOTE),
            None,
            Response::Ok(json!({"jobs":[],"next":null})),
        ));
        remove["node"] = REMOTE.into();
        assert_eq!(run(remove, steps).await["notice"], "Trigger removed.");
    }
}

#[tokio::test]
async fn unattached_chat_on_a_disposable_local_daemon() {
    use gent_daemon::config;
    use gent_protocol::AgentOp;
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let home = root.path().join("node");
    let cfg = config::initialize(&home, "desktop-triggers").unwrap();
    assert!(cfg.cluster.local_only && cfg.relay.is_none());
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let daemon = gent_daemon::run_until(&home, async {
        let _ = stopped.await;
    });
    let view = async {
        let registered = gent_daemon::request(
            &home,
            Rpc::Agent {
                credential: config::secret(),
                action: AgentOp::Register {
                    name: "Reviewer".into(),
                    provider: "claude-code".into(),
                },
            },
        )
        .await
        .unwrap();
        let agent = registered["agent"]["id"].as_str().unwrap().to_owned();
        let save = Request::SetWakeTrigger {
            node: cfg.node.id.clone(),
            agent: agent.clone(),
            name: "report".into(),
            prompt: "Review this report.".into(),
            schedule: Schedule::Interval { seconds: 86400 },
            action: Action::NewChat {
                context: "Fixture input".into(),
            },
        };
        let reply = save.respond(&home).await;
        assert_eq!(reply["notice"], "Trigger saved.", "{reply}");
        assert_eq!(reply["jobs"][0]["agent"], agent);
        assert_eq!(reply["jobs"][0]["action"]["context"], "Fixture input");
        assert!(reply["jobs"][0]["next_run_at"].is_i64());
        assert!(reply["jobs"][0]["last_run"].is_null());
        assert_eq!(
            reply["chats"].as_array().unwrap().len(),
            1,
            "scheduler excluded"
        );
        assert_eq!(reply["chats"][0]["supports_new_chat"], true);
        let remove = Request::RemoveWakeTrigger {
            node: cfg.node.id,
            agent,
            name: "report".into(),
        };
        assert_eq!(remove.respond(&home).await["jobs"], json!([]));
        stop.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(daemon, view);
    result.unwrap();
}
