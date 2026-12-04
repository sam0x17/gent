use super::*;
use crate::sync::test_http;
use futures_util::FutureExt;
use gent_protocol::file_objects::IncomingFile;
use std::{sync::Mutex, time::Duration};

const MARKER: &str = "X-Gent-Suspension: 1\r\n";

fn send(recipient: &str) -> AgentOp {
    AgentOp::Send {
        recipient: recipient.into(),
        request_id: Uuid::now_v7().to_string(),
        text: "fixture message".into(),
        files: vec![],
        file_ids: vec![],
    }
}

fn prepare_carrier(store: &mut Store, owner: &str, child: &str) -> Result<u64> {
    store.prepare_configuration_log(owner)?;
    let migration = store.configuration_log_migration()?.unwrap();
    let revision = store.accept_configuration_commit(&migration)?.head.sequence;
    store.execute(Request::Owner {
        credential: owner.into(),
        action: OwnerOp::WebLease {
            node_id: child.into(),
            seconds: 25,
        },
    })?;
    Ok(revision)
}

#[tokio::test]
async fn stale_rpc_admission_denies_sends_before_local_delivery_or_enqueue() -> Result<()> {
    let mut pair = Pair::new().await;
    let (child_home, child, child_key, child_chat) = host_web_chat(&mut pair);
    let home = pair.homes[0].path();
    let gateway = config::read_private(&child_home.path().join("owner.key"))?;
    let owner = config::read_private(&home.join("owner.key"))?;
    let [mut carrier, _] = pair.stores;
    let revision = prepare_carrier(&mut carrier, &owner, child.id())?;
    let native = |action| Request::Agent {
        credential: pair.keys[0].clone(),
        action,
    };
    let hosted = |action| Request::HostedAgent {
        node_id: child.id().into(),
        credential: child_key.clone(),
        gateway_credential: gateway.clone(),
        epoch: None,
        action,
    };

    // Only the mock service advances. The local store keeps the signed revision
    // that allowed all these participants, including the child on this carrier.
    let native_node = carrier.local_node_id().to_owned();
    let own_status = json!({
        "node_id": native_node,
        "suspended": true,
        "data_allowed": false,
        "generation": revision + 2,
        "sequence": revision + 2,
    });
    let (relay, requests) = test_http::service(vec![
        (204, vec![], MARKER),
        (204, vec![], MARKER),
        (204, vec![], MARKER),
        (409, vec![], ""),
        (403, vec![], ""),
        (409, vec![], ""),
        (403, vec![], ""),
        (403, vec![], ""),
        (200, serde_json::to_vec(&own_status)?, MARKER),
    ])
    .await;
    carrier.transport_relay = Some(relay);
    let carrier = Arc::new(Mutex::new(carrier));
    let rpc = |request| rpc_fixture::call(home, carrier.clone(), request);
    let remote = &pair.agents[1];
    let outbound = rpc(native(send(remote))).await?;
    let from_child = rpc(hosted(send(&pair.agents[0]))).await?;
    let to_child = rpc(native(send(&child_chat))).await?;

    let counts = || -> rusqlite::Result<(u64, u64, u64, u64)> {
        carrier.lock().unwrap().db.query_row(
            "SELECT (SELECT count(*) FROM messages), (SELECT count(*) FROM exchanges),
                (SELECT count(*) FROM network_events), (SELECT count(*) FROM stream_outbox)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
    };
    let admitted = counts()?;
    {
        let store = carrier.lock().unwrap();
        assert!(
            store
                .db
                .prepare("SELECT 1 FROM network_events WHERE subject=?1")?
                .exists([outbound["message_id"].as_str().unwrap()])?
        );
        let mut delivered = store
            .db
            .prepare("SELECT 1 FROM messages WHERE id=?1 AND recipient=?2")?;
        for (receipt, recipient) in [(&from_child, &pair.agents[0]), (&to_child, &child_chat)] {
            assert!(delivered.exists(params![receipt["message_id"].as_str().unwrap(), recipient])?);
        }
    }
    // 409 is the still-active native caller with an obsolete revision; 403
    // first denies the hosted caller, then the native caller itself.
    for (request, status) in [
        (native(send(remote)), "409"),
        (hosted(send(&pair.agents[0])), "403"),
        (native(send(&child_chat)), "409"),
        (hosted(AgentOp::Inbox), "403"),
        (native(send(remote)), "403"),
    ] {
        let error = rpc(request).await.unwrap_err().to_string();
        assert!(error.contains(status), "{error}");
        assert_eq!(counts()?, admitted);
    }

    let status = rpc(Request::Owner {
        credential: owner.clone(),
        action: OwnerOp::Status,
    })
    .await?;
    assert_eq!(status["node"]["id"], native_node);
    assert_eq!(status["authority"]["revision"], revision);
    let service_status = |credential| Request::Owner {
        credential,
        action: OwnerOp::NodeSuspensionStatus,
    };
    assert_eq!(
        rpc(service_status(config::secret()))
            .await
            .unwrap_err()
            .to_string(),
        "unauthorized"
    );
    assert_eq!(rpc(service_status(owner)).await?, own_status);
    let hosted_status = |gateway_credential| Request::HostedStatus {
        node_id: child.id().into(),
        gateway_credential,
    };
    assert!(rpc(hosted_status(config::secret())).await.is_err());
    assert_eq!(rpc(hosted_status(gateway)).await?["node"]["id"], child.id());

    let mut calls = tokio::time::timeout(Duration::from_secs(3), requests).await??;
    let (status_headers, status_body) = calls.pop().unwrap();
    assert!(status_headers.starts_with("GET /v1/configuration/status HTTP/1.1\r\n"));
    assert!(status_body.is_empty());
    let hosted_calls = [false, true, false, false, true, false, true, false];
    assert_eq!(calls.len(), hosted_calls.len());
    for ((headers, body), hosted) in calls.iter().zip(hosted_calls) {
        assert!(headers.contains(&format!("x-gent-revision: {revision}\r\n")));
        assert!(body.is_empty());
        if hosted {
            assert!(headers.starts_with("GET /v1/configuration/admission HTTP/1.1\r\n"));
            assert!(headers.contains(&format!("x-gent-peers: {}\r\n", child.id())));
        } else {
            assert!(headers.starts_with("GET /v1/configuration/admission/self HTTP/1.1\r\n"));
            assert!(!headers.contains("x-gent-peers:"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn stale_rpc_admission_keeps_unconfirmed_identity_read_only() -> Result<()> {
    let mut pair = Pair::new().await;
    let (child_home, child, child_key, child_chat) = host_web_chat(&mut pair);
    let home = pair.homes[0].path();
    let gateway = config::read_private(&child_home.path().join("owner.key"))?;
    let owner = config::read_private(&home.join("owner.key"))?;
    let [mut store, _] = pair.stores;
    let revision = prepare_carrier(&mut store, &owner, child.id())?;
    let (relay, requests) = test_http::service(vec![
        (204, vec![], MARKER),
        (204, vec![], MARKER),
        (409, vec![], ""),
        (403, vec![], ""),
    ])
    .await;
    store.transport_relay = Some(relay);
    let wake = store.sync_wakeup.clone();
    let store = Arc::new(Mutex::new(store));
    let rpc = |request| rpc_fixture::call(home, store.clone(), request);
    let native = |credential: &str| Request::Agent {
        credential: credential.into(),
        action: AgentOp::Identity,
    };
    let hosted = |credential: &str, gateway: &str| Request::HostedAgent {
        node_id: child.id().into(),
        credential: credential.into(),
        gateway_credential: gateway.into(),
        epoch: None,
        action: AgentOp::Identity,
    };
    let identities = || {
        [
            (native(&pair.keys[0]), &pair.agents[0]),
            (hosted(&child_key, &gateway), &child_chat),
        ]
    };
    let reset_heartbeat = |id: &str| -> Result<()> {
        store
            .lock()
            .unwrap()
            .db
            .execute("UPDATE agents SET last_seen=1 WHERE id=?1", [id])?;
        Ok(())
    };
    let last_seen =
        |id: &str| -> rusqlite::Result<i64> {
            store.lock().unwrap().db.query_row(
                "SELECT last_seen FROM agents WHERE id=?1",
                [id],
                |r| r.get(0),
            )
        };
    // Discard the notification from fixture setup, then observe each RPC independently.
    let _ = wake.notified().now_or_never();
    for (request, id) in identities() {
        reset_heartbeat(id)?;
        let full = rpc(request).await?;
        assert_eq!(full["agent"]["id"], *id);
        assert_eq!(full["messaging_enabled"], true);
        assert!(full["inbox_delivery"].is_object() && full["remote_ready"].is_boolean());
        assert!(last_seen(id)? > 1);
        assert!(wake.notified().now_or_never().is_some());
        reset_heartbeat(id)?;
    }
    let changes = store.lock().unwrap().db.total_changes();
    // Repeat with the same credentials after the fixture closes its listener.
    for (request, id) in identities().into_iter().chain(identities()) {
        let limited = rpc(request).await?;
        assert_eq!(limited["agent"]["id"], *id);
        assert_eq!(limited["messaging_enabled"], false);
        assert_eq!(limited["messaging_admission"], "unconfirmed");
        assert_eq!(limited.get("node_suspended"), Some(&Value::Null));
        assert_eq!(limited["local_node_suspended"], false);
        assert_eq!(limited["local_revision"], revision);
        assert!(limited.get("inbox_delivery").is_none() && limited.get("remote_ready").is_none());
        assert_eq!(last_seen(id)?, 1);
        assert!(wake.notified().now_or_never().is_none());
    }
    for invalid in [
        native(&child_key),
        hosted(&pair.keys[0], &gateway),
        hosted(&child_key, &owner),
    ] {
        assert!(rpc(invalid).await.is_err());
    }
    assert_eq!(store.lock().unwrap().db.total_changes(), changes);
    assert!(wake.notified().now_or_never().is_none());
    let calls = tokio::time::timeout(Duration::from_secs(3), requests).await??;
    assert_eq!(calls.len(), 4);
    for ((head, _), hosted) in calls.iter().zip([false, true, false, true]) {
        assert!(head.contains(&format!("x-gent-revision: {revision}\r\n")));
        if hosted {
            assert!(head.starts_with("GET /v1/configuration/admission "));
            assert!(head.contains(&format!("x-gent-peers: {}\r\n", child.id())));
        } else {
            assert!(head.starts_with("GET /v1/configuration/admission/self "));
        }
    }
    Ok(())
}

#[tokio::test]
async fn stale_rpc_admission_rechecks_file_upload_before_persistence() -> Result<()> {
    let pair = Pair::new().await;
    let home = pair.homes[0].path();
    let [mut store, _] = pair.stores;
    let revision = store.watch_revision()?;
    let (relay, requests) =
        test_http::service(vec![(204, vec![], MARKER), (403, vec![], "")]).await;
    store.transport_relay = Some(relay);
    let store = Arc::new(Mutex::new(store));
    let file = IncomingFile {
        request_id: Uuid::now_v7().to_string(),
        source_id: "b".repeat(64),
        name: "fixture.txt".into(),
        media_type: "text/plain".into(),
    };
    let client = crate::receive_file(home, pair.keys[0].clone(), file, b"fixture upload");
    let error = rpc_fixture::with_client(home, store.clone(), client)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("403"), "{error}");
    let calls = tokio::time::timeout(Duration::from_secs(3), requests).await??;
    assert_eq!(calls.len(), 2);
    for (headers, body) in calls {
        assert!(headers.starts_with("GET /v1/configuration/admission/self HTTP/1.1\r\n"));
        assert!(headers.contains(&format!("x-gent-revision: {revision}\r\n")));
        assert!(body.is_empty());
    }
    let rows: u64 = store.lock().unwrap().db.query_row(
        "SELECT (SELECT count(*) FROM file_imports) + (SELECT count(*) FROM agent_files)
                + (SELECT count(*) FROM file_objects) + (SELECT count(*) FROM file_chunks)",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(rows, 0);
    Ok(())
}
