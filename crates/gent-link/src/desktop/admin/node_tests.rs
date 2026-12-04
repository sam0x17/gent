use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::Parser;
use gent_crypto::NodeIdentity;
use gent_daemon::pairing::Snapshot;
use gent_protocol::PairingOp;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

async fn cli(home: &Path, verb: &str, selector: &str, request: &str) -> Result<()> {
    Box::pin(crate::execute(crate::Cli::try_parse_from([
        "gent",
        "--home",
        home.to_str().unwrap(),
        "--json",
        "--request-id",
        request,
        "node",
        verb,
        selector,
    ])?))
    .await
}

async fn manage(home: &Path, review: &NodeReviews, kind: &str, row: &Value) -> Result<Value> {
    let Request::Manage { action } = serde_json::from_value(json!({
        "op":"manage", "action":{"kind":kind,"id":row["id"],"at_revision":row["revision"]}
    }))?
    else {
        panic!("expected a node management action")
    };
    Ok(Box::pin(action.respond(home, review, &Progress::default())).await)
}

async fn decide(home: &Path, review: &NodeReviews, token: &Value, suspend: bool) -> Result<Value> {
    let action: Action = serde_json::from_value(
        json!({"kind":"decide_suspension","review_id":token,"suspend":suspend}),
    )?;
    Ok(Box::pin(action.respond(home, review, &Progress::default())).await)
}

async fn check_move_review(
    home: &Path,
    review: &NodeReviews,
    row: &Value,
    host: &str,
) -> Result<()> {
    // The preview and revalidation use real local owner RPCs. A changed revision
    // ends this test before a move can contact the bridge.
    let mut cfg = config::load(home)?;
    let origin = "http://127.0.0.1:1";
    cfg.cluster.local_only = false;
    cfg.relay = Some(config::RelayConfig {
        endpoint: origin.into(),
        credential_file: "relay.key".into(),
    });
    cfg.service = Some(config::ServiceConfig {
        origin: origin.into(),
        account_id: Uuid::new_v4().to_string(),
    });
    config::save(home, &cfg)?;

    let preview = async || -> Result<Value> {
        let reply = manage(home, review, "preview_web_move", row).await?;
        assert_eq!(reply["page"], "nodes");
        let details = &reply["move_preview"];
        assert_eq!(
            details["connector"],
            json!({"id":row["id"],"name":row["name"]}),
            "{reply}"
        );
        assert_eq!(details["host"]["id"], host);
        assert_eq!(details["destinations"][0]["id"], cfg.node.id);
        assert!(details["chats"].is_array());
        assert!(details.get("revision").is_none() && details["connector"].get("key").is_none());
        assert_eq!(
            Uuid::parse_str(details["review_id"].as_str().unwrap())?.get_version_num(),
            7
        );
        Ok(details["review_id"].clone())
    };
    let submit = async |token: &Value, destination: &str| -> Result<Value> {
        let action: Action = serde_json::from_value(
            json!({"kind":"move_web", "review_id":token, "destination":destination}),
        )?;
        Ok(Box::pin(action.respond(home, review, &Progress::default())).await)
    };
    let older = preview().await?;
    let current = preview().await?;
    assert_ne!(older, current);
    assert!(
        submit(&older, &cfg.node.id).await?["error"]
            .as_str()
            .unwrap()
            .contains("review has closed")
    );
    assert!(
        submit(&current, host).await?["error"]
            .as_str()
            .unwrap()
            .contains("listed in the move review")
    );
    assert!(
        submit(&current, &cfg.node.id).await?["error"]
            .as_str()
            .unwrap()
            .contains("review has closed")
    );
    let token = preview().await?;
    assert!(
        serde_json::from_value::<Action>(json!({"kind":"move_web","review_id":token})).is_err()
    );
    let alias = Uuid::new_v4().to_string();
    node::rename(
        home,
        &Uuid::new_v4().to_string(),
        row["id"].as_str().unwrap(),
        &alias,
    )
    .await?;
    let changed = submit(&token, &cfg.node.id).await?;
    assert!(
        changed["error"].as_str().unwrap().contains("refresh Nodes"),
        "{changed}"
    );
    let revision = owner(home, OwnerOp::Status).await?["authority"]["revision"].clone();
    let named_like_an_id = json!({"id":alias,"revision":revision});
    let reply = manage(home, review, "preview_web_move", &named_like_an_id).await?;
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("Selected connector changed")
    );
    Ok(())
}

// Use the real store and operator RPC. The fixture stands in for the ordering
// service by committing each signed candidate before the client polls its result.
async fn serve(home: &Path, listener: UnixListener) -> Result<()> {
    let mut store = gent_daemon::store::Store::open(home)?;
    loop {
        let (socket, _) = listener.accept().await?;
        let mut socket = BufReader::new(socket);
        let mut line = String::new();
        socket.read_line(&mut line).await?;
        let response = store.handle(serde_json::from_str(&line)?);
        if let Some(migration) = store.configuration_log_migration()? {
            store.accept_configuration_commit(&migration)?;
        }
        for id in store.pending_configuration_proposals()? {
            let candidate = store.prepare_configuration_proposal(&id)?;
            store.accept_configuration_commit(&candidate)?;
            drop(store);
            store = gent_daemon::store::Store::open(home)?;
        }
        let mut bytes = serde_json::to_vec(&response)?;
        bytes.push(b'\n');
        socket.get_mut().write_all(&bytes).await?;
    }
}

#[tokio::test]
async fn cli_and_desktop_change_the_same_signed_member_and_reject_a_stale_dialog() -> Result<()> {
    node_fixture(Scenario::HostedSuspension).await
}

#[tokio::test]
async fn native_node_without_web_connectors_suspends_without_a_decision() -> Result<()> {
    node_fixture(Scenario::NativeSuspension).await
}

#[tokio::test]
async fn desktop_move_requires_the_current_preview_and_an_explicit_reviewed_destination()
-> Result<()> {
    node_fixture(Scenario::Move).await
}

enum Scenario {
    NativeSuspension,
    HostedSuspension,
    Move,
}

async fn node_fixture(scenario: Scenario) -> Result<()> {
    let hosted_child = !matches!(scenario, Scenario::NativeSuspension);
    let root = tempfile::tempdir_in("/tmp")?;
    let home = root.path().join("node");
    let cfg = config::initialize(&home, "suspension-test")?;
    assert!(cfg.cluster.local_only && cfg.relay.is_none());
    gent_daemon::entitlements::grant_test(&home, &cfg);
    let listener = UnixListener::bind(home.join("daemon.sock"))?;
    let inspect = async {
        let pair = |action| {
            owner(
                &home,
                OwnerOp::Pair {
                    cluster_id: cfg.cluster.id.clone(),
                    action,
                },
            )
        };
        let peer = NodeIdentity::generate()?;
        let child = NodeIdentity::generate()?;
        let mut enrollments = vec![(&peer, "Test peer")];
        if hosted_child {
            enrollments.push((&child, "Hosted admin"));
        }
        for (node, name) in enrollments {
            let base: Snapshot = serde_json::from_value(pair(PairingOp::Snapshot).await?)?;
            let enrollment = node.request_enrollment(
                &base.anchor,
                &base.checkpoint,
                name,
                gent_daemon::store::now() as u64,
            )?;
            pair(PairingOp::Enroll {
                request: STANDARD.encode(enrollment.encode()?),
            })
            .await?;
        }
        if hosted_child {
            crate::configure(
                &home,
                &Uuid::new_v4().to_string(),
                ConfigurationEdit::HostNode {
                    node_id: child.id().into(),
                    parent: peer.id().into(),
                },
            )
            .await?;
        }
        let legacy = cli(&home, "suspend", peer.id(), &Uuid::new_v4().to_string()).await;
        assert!(
            legacy
                .unwrap_err()
                .to_string()
                .contains("gent cluster upgrade")
        );
        owner(&home, OwnerOp::PreparePeerConfiguration).await?;
        for verb in ["suspend", "resume"] {
            for selector in [&cfg.node.id, &cfg.node.name] {
                let result = cli(&home, verb, selector, &Uuid::new_v4().to_string()).await;
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("run the command on another active member")
                );
            }
        }

        let row = async |id: &str| -> Result<Value> {
            let nodes = owner(&home, OwnerOp::Nodes).await?;
            Ok(node::find_member(&nodes, id)?.unwrap().clone())
        };
        let review = NodeReviews::default();
        if matches!(scenario, Scenario::Move) {
            return check_move_review(&home, &review, &row(child.id()).await?, peer.id()).await;
        }
        if !hosted_child {
            cli(&home, "suspend", "Test peer", &Uuid::new_v4().to_string()).await?;
            assert_eq!(row(peer.id()).await?["suspended"], true);
            cli(&home, "resume", peer.id(), &Uuid::new_v4().to_string()).await?;
            let changed = manage(&home, &review, "suspend_node", &row(peer.id()).await?).await?;
            assert!(
                changed["notice"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("Test peer ({}) is suspended.", peer.id())),
                "{changed}"
            );
            return Ok(());
        }
        let active = row(peer.id()).await?;
        let unattended = node::suspension::begin(
            &home,
            &Uuid::new_v4().to_string(),
            "Test peer",
            None,
            &Progress::default(),
        )
        .await?;
        assert!(matches!(unattended, node::suspension::Outcome::Review(_)));
        let first = manage(&home, &review, "suspend_node", &active).await?;
        assert_eq!(first["review_target"], peer.id());
        assert_eq!(first["review_target_name"], "Test peer");
        assert!(
            first["review_text"]
                .as_str()
                .unwrap()
                .contains(&format!("Hosted admin ({})", child.id()))
        );
        assert!(
            first["review_text"]
                .as_str()
                .unwrap()
                .contains(&format!("hosted by Test peer ({})", peer.id()))
        );
        assert!(decide(&home, &review, &json!(Uuid::new_v4()), true).await?["error"].is_string());
        assert!(decide(&home, &review, &first["review_id"], false).await?["notice"].is_string());
        assert!(decide(&home, &review, &first["review_id"], true).await?["error"].is_string());
        assert_eq!(row(peer.id()).await?["suspended"], false);
        let outdated = manage(&home, &review, "suspend_node", &active).await?;
        node::rename(
            &home,
            &Uuid::new_v4().to_string(),
            child.id(),
            "Renamed connector",
        )
        .await?;
        let stale = decide(&home, &review, &outdated["review_id"], true).await?;
        let warning = stale["error"].as_str().unwrap();
        assert!(
            warning.contains("review changed") && warning.contains("Renamed connector"),
            "{stale}"
        );
        assert_eq!(row(peer.id()).await?["suspended"], false);
        let first = manage(&home, &review, "suspend_node", &row(peer.id()).await?).await?;
        let request_id = first["review_id"].as_str().unwrap();
        let changed = decide(&home, &review, &first["review_id"], true).await?;
        assert!(
            changed["notice"]
                .as_str()
                .unwrap()
                .contains("Suspension applied"),
            "{changed}"
        );
        let suspended = row(peer.id()).await?;
        assert_eq!(suspended["suspended"], true);
        assert_eq!(suspended["messaging_enabled"], false);
        assert_eq!(suspended["admin_granted"], true);
        assert_eq!(suspended["can_configure"], false);
        let inherited = row(child.id()).await?;
        assert_eq!(inherited["suspended"], false);
        assert_eq!(inherited["messaging_enabled"], false);
        assert_eq!(inherited["admin_granted"], true);
        assert_eq!(inherited["can_configure"], false);
        let restored = manage(&home, &review, "resume_node", &suspended).await?;
        assert_eq!(
            restored["notice"], "Configuration change: applied",
            "{restored}"
        );

        cli(&home, "suspend", peer.id(), request_id).await?;
        let active = row(peer.id()).await?;
        assert_eq!(
            active["suspended"], false,
            "retry preserves the original result"
        );
        assert_eq!(active["can_configure"], true);
        let fresh = manage(&home, &review, "suspend_node", &active).await?;
        let changed = decide(&home, &review, &fresh["review_id"], true).await?;
        assert!(
            changed["notice"]
                .as_str()
                .unwrap()
                .contains("Suspension applied"),
            "{changed}"
        );
        let stale = manage(&home, &review, "resume_node", &suspended).await?;
        assert!(
            stale["error"]
                .as_str()
                .unwrap()
                .contains("suspension changed"),
            "{stale}"
        );
        assert_eq!(row(peer.id()).await?["suspended"], true);
        cli(&home, "resume", peer.id(), &Uuid::new_v4().to_string()).await?;
        let resumed = row(peer.id()).await?;
        assert_eq!(resumed["suspended"], false);
        assert_eq!(resumed["messaging_enabled"], true);
        assert_eq!(resumed["can_configure"], true);
        let child = row(child.id()).await?;
        assert_eq!(child["suspended"], false);
        assert_eq!(child["messaging_enabled"], true);
        assert_eq!(child["can_configure"], true);
        assert_eq!(
            owner(&home, OwnerOp::Status).await?["node_suspended"],
            false
        );
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        result = serve(&home, listener) => result,
        result = Box::pin(inspect) => result,
    }
}

#[tokio::test]
async fn operator_can_read_relay_suspension_before_local_configuration_catches_up() -> Result<()> {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::get,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let root = tempfile::tempdir_in("/tmp")?;
    let home = root.path().join("node");
    let mut cfg = config::initialize(&home, "lagging-node")?;
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    cfg.cluster.local_only = false;
    cfg.relay = Some(config::RelayConfig {
        endpoint: format!("http://{}", relay.local_addr()?),
        credential_file: "relay.key".into(),
    });
    cfg.extra.insert(
        "transport".into(),
        toml::Value::try_from(json!({"direct":"off","helper":"off"}))?,
    );
    config::save(&home, &cfg)?;
    let token = format!("gent_t1.1.{}", "a".repeat(64));
    config::write_private(&home.join("relay.key"), token.as_bytes())?;
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let route = get(move |headers: HeaderMap| {
        assert_eq!(headers["x-gent-authority"], "3");
        assert!(headers["authorization"] == format!("Bearer {token}"));
        let n = calls.fetch_add(1, Ordering::SeqCst);
        let response = json!({"node_id":cfg.node.id,"suspended":n<2,"data_allowed":false,"generation":7,"sequence":9});
        async move {
            if n < 3 {
                (
                    [("x-gent-suspension", "1"), ("cache-control", "no-store")],
                    Json(response),
                )
                    .into_response()
            } else {
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            }
        }
    });
    let server = tokio::spawn(
        axum::serve(
            relay,
            Router::new().route("/v1/configuration/status", route),
        )
        .into_future(),
    );
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let daemon = gent_daemon::run_until(&home, async {
        let _ = stopped.await;
    });
    let inspect = async {
        // The first ordinary request waits for the fixture daemon's socket.
        let _ = owner(&home, OwnerOp::Nodes).await?;
        let denied = gent_daemon::request(
            &home,
            gent_protocol::Request::Owner {
                credential: config::secret(),
                action: OwnerOp::NodeSuspensionStatus,
            },
        )
        .await;
        assert!(denied.unwrap_err().to_string().contains("unauthorized"));
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let status = node::cluster_status(&home).await?;
        assert_eq!(status["node_suspended"], false);
        assert_eq!(status["relay_suspension"]["suspended"], true);
        let display = crate::display::render(crate::display::View::Cluster, &status)?;
        assert!(
            display.contains("Signed messaging") && display.contains("Suspended at sequence 9")
        );
        let explicit = relay_status(&home).await;
        assert_eq!(explicit["detail"], "Suspended at sequence 9");
        assert_eq!(explicit["node_id"], status["node"]["id"]);
        assert_eq!(explicit["data_allowed"], false);
        let inherited = relay_status(&home).await;
        assert_eq!(inherited["detail"], "Host suspended at sequence 9");
        assert_eq!(inherited["data_allowed"], false);
        assert!(
            relay_status(&home).await["detail"]
                .as_str()
                .unwrap()
                .starts_with("Unavailable")
        );
        assert_eq!(count.load(Ordering::SeqCst), 4);
        Ok::<_, anyhow::Error>(())
    };
    let (daemon, result) = tokio::join!(daemon, async {
        let result = inspect.await;
        let _ = stop.send(());
        result
    });
    server.abort();
    daemon?;
    result
}
