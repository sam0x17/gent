use super::{rpc_fixture::call as socket_call, *};
use crate::sync::direct::{
    Direct,
    session::{self, Prepared},
};
use std::sync::Mutex;

#[tokio::test]
async fn repeated_direct_advertisements_use_the_peer_cursor_without_sent_records() -> Result<()> {
    let mut pair = Pair::new().await;
    super::directory_push_tests::negotiate(&mut pair);
    for _ in 0..3 {
        let endpoint = iroh::EndpointAddr::new(iroh::SecretKey::generate().public())
            .with_ip_addr("127.0.0.1:49152".parse()?);
        pair.stores[0].advertise_direct(endpoint.clone())?;
        pair.stores[0].advertise_direct(endpoint.clone())?;
        let id: String = pair.stores[0].db.query_row(
            "SELECT id FROM network_events WHERE json_extract(CAST(body AS TEXT),'$.event.kind')='direct'",
            [], |r| r.get(0),
        )?;
        pair.pump();
        pair.stores[1].direct_allowed(endpoint.id)?;
        pair.reopen(0);
        pair.stores[0].advertise_direct(endpoint)?;
        let db = &pair.stores[0].db;
        assert!(
            !db.prepare("SELECT 1 FROM network_sent WHERE id=?1")?
                .exists([id])?
        );
        assert!(!db.prepare("SELECT 1 FROM network_events WHERE json_extract(CAST(body AS TEXT),'$.event.kind')='direct'")?.exists([])?);
    }
    Ok(())
}

#[tokio::test]
async fn direct_file_download_resumes_missing_chunks_and_obeys_current_access() {
    let mut pair = Pair::new().await;
    super::directory_push_tests::negotiate(&mut pair);
    let bytes = vec![0xe7; gent_crypto::files::CHUNK_BYTES + 13];
    let sent = send_attachment(&mut pair, &bytes);
    let id: String = pair.stores[0]
        .db
        .query_row(
            "SELECT object_id FROM agent_files WHERE message=?1",
            [sent["message_id"].as_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    let first = pair.stores[0].file_upload(&id, 0).unwrap();
    pair.stores[0].file_uploaded(&id, &[0, 1]).unwrap();
    pair.pump();
    pair.stores[1].file_received(&id, 0, &first).unwrap();
    let job = pair.stores[1].file_transfer(&id).unwrap().unwrap();
    assert_eq!(job.missing, vec![1]);

    let health = pair.stores.each_ref().map(|s| s.sync_health.clone());
    let stores = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let sender = Direct::start(stores[0].clone(), health[0].clone())
        .await
        .unwrap()
        .unwrap();
    let receiver = Direct::start(stores[1].clone(), health[1].clone())
        .await
        .unwrap()
        .unwrap();
    sender.advertise(stores[0].clone()).await.unwrap();
    receiver.advertise(stores[1].clone()).await.unwrap();
    pump(&stores);
    let other = iroh::SecretKey::generate().public();
    assert!(
        stores[0]
            .lock()
            .unwrap()
            .peer_file_chunk(other, &id, 1)
            .is_err()
    );
    let chunk = receiver
        .file_chunk(stores[1].clone(), &job.peer, &id, &job.manifest, 1)
        .await
        .unwrap();
    assert_eq!(
        chunk,
        stores[0].lock().unwrap().file_upload(&id, 1).unwrap()
    );
    stores[1]
        .lock()
        .unwrap()
        .file_received(&id, 1, &chunk)
        .unwrap();
    assert!(
        stores[1]
            .lock()
            .unwrap()
            .file_transfer(&id)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        health[1].snapshot()["direct_traffic"]["received_file_chunk_bytes"],
        chunk.len()
    );

    config::edit_local(pair.homes[0].path(), |cfg| {
        cfg.extra.insert(
            "transport".into(),
            toml::Value::try_from(config::Transport {
                direct: config::Direct::Off,
                ..Default::default()
            })?,
        );
        Ok(())
    })
    .unwrap();
    assert!(
        receiver
            .file_chunk(stores[1].clone(), &job.peer, &id, &job.manifest, 0)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn bootstrap_can_stop_only_after_a_verified_receipt_for_the_current_link() {
    let pair = Pair::new().await;
    let peer = pair.stores[1].identity.node.id();
    let group = pair.group();
    assert!(!pair.stores[0].mesh_link_confirmed(peer).unwrap());
    assert!(!pair.stores[0].mesh_link_confirmed("absent").unwrap());
    let receipt = pair.stores[1].transport_receipt(&group, false).unwrap();
    assert!(receipt.sequence() > 0);
    pair.stores[0]
        .transport_confirm(&group, false, Some(&receipt))
        .unwrap();
    assert!(pair.stores[0].mesh_link_confirmed(peer).unwrap());
    // Even intact signed bytes cannot authorize a different persisted floor.
    pair.stores[0]
        .db
        .execute(
            "UPDATE stream_confirmed SET sequence=sequence+1 WHERE group_id=?1",
            [&group],
        )
        .unwrap();
    assert!(pair.stores[0].mesh_link_confirmed(peer).is_err());
    pair.stores[0]
        .db
        .execute(
            "UPDATE stream_confirmed SET sequence=sequence-1, receipt=x'00' WHERE group_id=?1",
            [&group],
        )
        .unwrap();
    assert!(pair.stores[0].mesh_link_confirmed(peer).is_err());
}

#[tokio::test]
async fn direct_delivers_with_signed_receipts_and_disabled_path_preserves_cloud_retry() {
    let mut pair = Pair::new().await;
    super::directory_push_tests::negotiate(&mut pair);
    let account = Uuid::new_v4().to_string();
    for (store, home) in pair.stores.iter_mut().zip(&pair.homes) {
        store.config.cluster.local_only = false;
        store.config.service = Some(config::ServiceConfig {
            account_id: account.clone(),
            origin: "https://accounts.example".into(),
        });
        config::save(home.path(), &store.config).unwrap();
    }
    let health: Vec<_> = pair.stores.iter().map(|s| s.sync_health.clone()).collect();
    let keys = pair.keys.clone();
    let ids = pair.agents.clone();
    let [left, right] = pair.stores;
    let stores = [Arc::new(Mutex::new(left)), Arc::new(Mutex::new(right))];
    let a = Direct::start(stores[0].clone(), health[0].clone())
        .await
        .unwrap()
        .unwrap();
    let b = Direct::start(stores[1].clone(), health[1].clone())
        .await
        .unwrap()
        .unwrap();
    a.advertise(stores[0].clone()).await.unwrap();
    b.advertise(stores[1].clone()).await.unwrap();
    pump(&stores);
    let stream = stores[0]
        .lock()
        .unwrap()
        .data_streams()
        .unwrap()
        .into_iter()
        .find(|s| s.outgoing)
        .unwrap();
    let send = || {
        stores[0]
            .lock()
            .unwrap()
            .execute(Request::Agent {
                credential: keys[0].clone(),
                action: AgentOp::Send {
                    recipient: ids[1].clone(),
                    request_id: Uuid::now_v7().to_string(),
                    text: "direct proof".into(),
                    files: vec![],
                    file_ids: vec![],
                },
            })
            .unwrap()
    };
    let sent = send();
    crate::sync::exercise_busy_delivery(stores[0].clone(), stream.clone(), a.clone()).await;
    let inbox = stores[1]
        .lock()
        .unwrap()
        .execute(Request::Agent {
            credential: keys[1].clone(),
            action: AgentOp::Inbox,
        })
        .unwrap();
    assert_eq!(inbox[0]["id"], sent["message_id"]);
    assert!(
        stores[0]
            .lock()
            .unwrap()
            .transport_confirm(&stream.group, false, None)
            .unwrap()
            .is_some()
    );
    // Cloud sees the same persisted history after direct confirmation, without
    // importing a second message. No re-encryption is needed for fallback.
    pump(&stores);
    // Commit a new packet but lose its receipt. The sender must retain its exact
    // ciphertext until the retried batch returns signed committed evidence.
    send();
    let (endpoint, next) = {
        let mut receiver = stores[1].lock().unwrap();
        let endpoint: String = receiver
            .db
            .query_row("SELECT endpoint FROM direct_peers", [], |r| r.get(0))
            .unwrap();
        (
            endpoint.parse::<iroh::EndpointId>().unwrap(),
            receiver.data_next(&stream.group).unwrap(),
        )
    };
    let packet = {
        let mut sender = stores[0].lock().unwrap();
        sender.data_prepare(&stream.group).unwrap();
        sender.data_outgoing(&stream.group, next).unwrap().unwrap()
    };
    {
        let mut receiver = stores[1].lock().unwrap();
        // The first direct exchange established QUIC and pinned this endpoint.
        // Try its authenticated batch again on the same reader after downgrade.
        std::fs::remove_file(pair.homes[1].path().join("test-entitlement")).unwrap();
        assert!(
            receiver
                .direct_receive(endpoint, &stream.group, vec![packet.clone()])
                .is_err()
        );
        assert!(receiver.data_streams().unwrap().is_empty());
        assert!(receiver.data_receive(&packet).is_err());
        crate::entitlements::grant_test(pair.homes[1].path(), &receiver.config);
        let stranger = iroh::SecretKey::generate().public();
        assert!(
            receiver
                .direct_receive(stranger, &stream.group, vec![packet.clone()])
                .is_err()
        );
        assert_eq!(receiver.data_next(&stream.group).unwrap(), next);
        let _lost_receipt = receiver
            .direct_receive(endpoint, &stream.group, vec![packet.clone()])
            .unwrap();
        // A replay after receipt loss is accepted without importing a new chat
        // message. It must produce the same committed receipt sequence.
        assert_eq!(
            receiver
                .direct_receive(endpoint, &stream.group, vec![packet.clone()])
                .unwrap()
                .sequence(),
            next
        );
    }
    std::fs::remove_file(pair.homes[0].path().join("test-entitlement")).unwrap();
    assert!(
        a.transfer(
            stores[0].clone(),
            &stream,
            &health[0],
            &mut Prepared::default()
        )
        .await
        .is_none()
    );
    {
        let sender = stores[0].lock().unwrap();
        assert!(sender.data_outgoing(&stream.group, next).is_err());
        crate::entitlements::grant_test(pair.homes[0].path(), &sender.config);
    }
    assert_eq!(
        stores[0]
            .lock()
            .unwrap()
            .data_outgoing(&stream.group, next)
            .unwrap()
            .unwrap()
            .encode()
            .unwrap(),
        packet.encode().unwrap()
    );
    // The accepting endpoint has a presence challenge to push while the
    // original initiator is retrying. Both use the already open connection.
    let reverse = {
        let mut receiver = stores[1].lock().unwrap();
        receiver
            .db
            .execute("UPDATE node_presence SET next_probe_at=0", [])
            .unwrap();
        receiver.presence_tick().unwrap();
        receiver
            .data_streams()
            .unwrap()
            .into_iter()
            .find(|s| s.outgoing)
            .unwrap()
    };
    let mut forward_batch = Prepared::default();
    let mut reverse_batch = Prepared::default();
    let (forward, backward) = tokio::join!(
        a.transfer(stores[0].clone(), &stream, &health[0], &mut forward_batch),
        b.transfer(stores[1].clone(), &reverse, &health[1], &mut reverse_batch),
    );
    assert!(forward.unwrap().unwrap().is_some());
    assert!(backward.unwrap().unwrap().is_some());
    for side in &health {
        let direct = &side.snapshot()["direct_traffic"];
        assert_eq!(direct["connections_opened"], 1);
        assert_eq!(direct["binary_send_streams_opened"], 1);
        assert!(direct["connections_reused"].as_u64().unwrap() > 0);
    }
    pump(&stores);
    let before = health[0].snapshot()["direct_traffic"].clone();
    assert!(
        a.transfer(
            stores[0].clone(),
            &stream,
            &health[0],
            &mut Prepared::default()
        )
        .await
        .unwrap()
        .unwrap()
        .is_none()
    );
    assert_eq!(health[0].snapshot()["direct_traffic"], before);
    config::edit_local(pair.homes[1].path(), |cfg| {
        cfg.extra.insert(
            "transport".into(),
            toml::Value::try_from(config::Transport {
                direct: config::Direct::Off,
                ..Default::default()
            })?,
        );
        Ok(())
    })
    .unwrap();
    send();
    assert!(
        a.transfer(
            stores[0].clone(),
            &stream,
            &health[0],
            &mut Prepared::default()
        )
        .await
        .is_none()
    );
    pump(&stores);
    let inbox = stores[1]
        .lock()
        .unwrap()
        .execute(Request::Agent {
            credential: keys[1].clone(),
            action: AgentOp::Inbox,
        })
        .unwrap();
    assert_eq!(inbox.as_array().unwrap().len(), 3);
    drop(a);
    drop(b);
}

#[tokio::test]
async fn session_restart_retries_the_exact_batch_until_the_reader_signs_its_history() {
    let mut pair = Pair::new().await;
    let group = pair.group();
    let base = pair.stores[1].transport_receipt(&group, false).unwrap();
    pair.stores[0]
        .transport_confirm(&group, false, Some(&base))
        .unwrap();
    let message = pair.send(vec![]).unwrap();
    let sender_id = pair.stores[0].identity.node.id().to_owned();
    let [sender, receiver] = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let mut sent_bytes = Vec::new();
    let mut signed = None;
    let receiver_store = receiver.clone();
    let peer = sender_id.clone();
    let lost = session::push(sender.clone(), &group, &mut Prepared::default(), |bytes| {
        sent_bytes = bytes.clone();
        let saved = &mut signed;
        async move {
            assert!(
                session::accept(
                    receiver_store.clone(),
                    session::Peer::Node("wrong".into()),
                    &bytes
                )
                .await
                .is_err()
            );
            *saved =
                Some(session::accept(receiver_store, session::Peer::Node(peer), &bytes).await?);
            anyhow::bail!("lost response")
        }
    })
    .await;
    assert!(lost.is_err());
    drop(sender);
    let sender = Arc::new(Mutex::new(Store::open(pair.homes[0].path()).unwrap()));
    let signed = gent_crypto::stream::Receipt::decode_compact(&signed.unwrap()).unwrap();
    let wrong_signer = gent_crypto::NodeIdentity::generate()
        .unwrap()
        .sign_stream_receipt(&group, signed.sequence(), signed.digest())
        .unwrap();
    let wrong_history = receiver
        .lock()
        .unwrap()
        .identity
        .node
        .sign_stream_receipt(&group, signed.sequence(), [7; 32])
        .unwrap();
    let wrong_group = receiver
        .lock()
        .unwrap()
        .identity
        .node
        .sign_stream_receipt(b"other", signed.sequence(), signed.digest())
        .unwrap();

    for invalid in [base.clone(), wrong_signer, wrong_history, wrong_group] {
        let result = session::push(sender.clone(), &group, &mut Prepared::default(), |bytes| {
            assert_eq!(bytes, sent_bytes);
            std::future::ready(invalid.encode_compact())
        })
        .await;
        assert!(result.is_err());
        assert_eq!(
            sender
                .lock()
                .unwrap()
                .transport_confirm(&group, false, None)
                .unwrap(),
            Some(base.clone())
        );
    }

    let accepted = session::push(sender.clone(), &group, &mut Prepared::default(), |bytes| {
        assert_eq!(bytes, sent_bytes);
        let receiver = receiver.clone();
        async move { session::accept(receiver, session::Peer::Node(sender_id), &bytes).await }
    })
    .await
    .unwrap();
    assert_eq!(accepted.unwrap().last, signed.sequence());
    assert_eq!(
        sender
            .lock()
            .unwrap()
            .transport_confirm(&group, false, None)
            .unwrap(),
        Some(signed)
    );
    assert!(
        session::push(sender, &group, &mut Prepared::default(), |_| {
            std::future::ready(Err(anyhow::anyhow!("unexpected empty probe")))
        })
        .await
        .unwrap()
        .is_none()
    );
    let inbox = receiver
        .lock()
        .unwrap()
        .execute(Request::Agent {
            credential: pair.keys[1].clone(),
            action: AgentOp::Inbox,
        })
        .unwrap();
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], message["message_id"]);
}

pub(super) fn pump(stores: &[Arc<Mutex<Store>>; 2]) {
    for _ in 0..100 {
        let mut progress = false;
        for i in 0..2 {
            let mut sender = stores[i].lock().unwrap();
            let mut receiver = stores[1 - i].lock().unwrap();
            for entry in sender
                .data_streams()
                .unwrap()
                .into_iter()
                .filter(|s| s.outgoing)
            {
                let next = receiver.data_next(&entry.group).unwrap();
                sender.data_prepare(&entry.group).unwrap();
                if let Some(packet) = sender.data_outgoing(&entry.group, next).unwrap() {
                    receiver.data_receive(&packet).unwrap();
                    progress = true;
                }
                let receipt = receiver.transport_receipt(&entry.group, false).unwrap();
                sender
                    .transport_confirm(&entry.group, false, Some(&receipt))
                    .unwrap();
            }
        }
        if !progress {
            return;
        }
    }
    panic!("direct proof history did not drain");
}

#[tokio::test]
async fn remote_dashboard_html_requires_current_owner_peer_revision_and_file() -> Result<()> {
    use crate::sync::direct::board_html;
    use gent_protocol::dashboard::{HtmlProbe, HtmlProjection};
    let html = format!("<main>{}</main>", "é".repeat(14_112));
    let mut file = Uuid::nil();
    // Both mutations predate enrollment. The new viewer must discover the current
    // native revision without any object grant, file copy or original attach event.
    let mut pair = Pair::with_initial_owner(true, |store, credential| {
        let mut call = |action| store.execute(Request::Agent { credential: credential.to_owned(), action });
        let paths = call(AgentOp::FilePaths)?;
        std::fs::write(Path::new(paths["import_directory"].as_str().unwrap()).join("synthetic.html"), &html)?;
        let imported = call(AgentOp::FileImport {request_id: Uuid::now_v7().to_string(),
            name:"synthetic.html".into(), media_type:"text/html".into()})?;
        file = Uuid::parse_str(imported["file"]["id"].as_str().unwrap())?;
        let board = serde_json::from_value(json!({"title":"Native","widgets":[{"id":"phase","label":"Phase","kind":"text","value":"Ready"}]}))?;
        call(AgentOp::DashboardDefine {expected_revision:0, board})?;
        call(AgentOp::DashboardAttachHtml {expected_revision:1, file_id:file})?;
        Ok(())
    }).await;
    super::directory_push_tests::negotiate(&mut pair);
    let agent = Uuid::parse_str(&pair.agents[0])?;
    pair.reopen(1);
    let page = pair.owner(1, OwnerOp::Dashboards { after: None })?;
    let carrier = pair.stores[0].local_node_id().to_owned();
    assert_eq!(page["remote_html_candidates"][carrier], json!([agent]));
    assert_eq!(page["rows"][0]["revision"], 2);
    assert!(page["rows"][0]["board"].get("static_html").is_none());

    let owner = config::read_private(&pair.homes[1].path().join("owner.key"))?;
    let health = pair.stores.each_ref().map(|s| s.sync_health.clone());
    let stores = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let sender = Direct::start(stores[0].clone(), health[0].clone())
        .await?
        .unwrap();
    let viewer = Direct::start(stores[1].clone(), health[1].clone())
        .await?
        .unwrap();
    sender.advertise(stores[0].clone()).await?;
    viewer.advertise(stores[1].clone()).await?;
    pump(&stores);
    let probe = |revision, known_sha256| HtmlProbe {
        agent,
        revision,
        known_sha256,
    };
    let read = |probes| board_html::read(stores[1].clone(), owner.clone(), probes);
    let first = read(vec![probe(2, None)]).await?;
    let [document] = first.as_slice() else {
        panic!("expected one document")
    };
    assert_eq!(document.static_html.as_deref(), Some(html.as_str()));
    let digest = document.sha256.clone();
    assert_eq!(digest, hash(&html));
    let known = probe(2, Some(digest.clone()));
    let second: Vec<HtmlProjection> = read(vec![known.clone()]).await?;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].sha256, digest);
    assert!(second[0].static_html.is_none());
    eprintln!(
        "remote dashboard app payload bytes: first request {} reply {}, conditional request {} reply {}, HTML {} then 0",
        32 + serde_json::to_vec(&[probe(2, None)])?.len(),
        serde_json::to_vec(&first)?.len(),
        32 + serde_json::to_vec(std::slice::from_ref(&known))?.len(),
        serde_json::to_vec(&second)?.len(),
        html.len()
    );
    assert!(
        board_html::read(stores[1].clone(), "wrong".into(), vec![known.clone()])
            .await
            .is_err()
    );
    assert!(read(vec![probe(1, None)]).await.is_err());
    assert!(
        stores[0]
            .lock()
            .unwrap()
            .serve_board_html(
                iroh::SecretKey::generate().public(),
                [0; 32],
                std::slice::from_ref(&known)
            )
            .is_err()
    );
    // Here the authoritative writer has a new policy checkpoint. Even this
    // agent-owned import requires agreement before a new disclosure.
    {
        let mut source = stores[0].lock().unwrap();
        source.execute(Request::Owner {
            credential: config::read_private(&pair.homes[0].path().join("owner.key"))?,
            action: OwnerOp::SetPolicy {
                policy: Policy::default(),
            },
        })?;
    }
    assert!(read(vec![known.clone()]).await?.is_empty());
    {
        let source = stores[0].lock().unwrap();
        let mut viewer = stores[1].lock().unwrap();
        for stream in source
            .sync_streams()?
            .into_iter()
            .filter(|s| s.configuration && s.outgoing)
        {
            loop {
                source.sync_prepare(&stream.group)?;
                let Some(packet) =
                    source.sync_outgoing(&stream.group, viewer.sync_next(&stream.group)?)?
                else {
                    break;
                };
                viewer.sync_receive(&packet)?;
            }
        }
    }
    assert_eq!(read(vec![known.clone()]).await?.len(), 1);
    let grant = pair.homes[0].path().join("test-entitlement");
    let test_id = std::fs::read(&grant)?;
    std::fs::remove_file(&grant)?;
    assert!(read(vec![known.clone()]).await.is_err());
    config::write_private(&grant, &test_id)?;
    assert_eq!(read(vec![known.clone()]).await?.len(), 1);
    stores[0].lock().unwrap().db.execute(
        "UPDATE file_objects SET expires_at=1 WHERE id=?1",
        [file.to_string()],
    )?;
    assert!(read(vec![known.clone()]).await?.is_empty());
    stores[0].lock().unwrap().execute(Request::Agent {
        credential: pair.keys[0].clone(),
        action: AgentOp::DashboardDelete {
            expected_revision: 2,
        },
    })?;
    // Even before the native tombstone reaches the reader, the carrier declines.
    assert!(read(vec![known.clone()]).await?.is_empty());
    pump(&stores);
    assert!(read(vec![known]).await.is_err());
    Ok(())
}

pub(super) async fn connect(stores: &[Arc<Mutex<Store>>; 2]) -> Result<[Arc<Direct>; 2]> {
    let health = stores
        .each_ref()
        .map(|s| s.lock().unwrap().sync_health.clone());
    let a = Direct::start(stores[0].clone(), health[0].clone())
        .await?
        .unwrap();
    let b = Direct::start(stores[1].clone(), health[1].clone())
        .await?
        .unwrap();
    a.advertise(stores[0].clone()).await?;
    b.advertise(stores[1].clone()).await?;
    pump(stores);
    Ok([a, b])
}

#[path = "direct_board_grant_tests.rs"]
mod board_grant_tests;

#[path = "direct_trigger_tests.rs"]
mod direct_trigger_tests;
#[path = "direct_tunnel_tests.rs"]
mod direct_tunnel_tests;

#[tokio::test]
async fn stale_direct_receiver_rechecks_authority_for_the_same_authenticated_endpoint() -> Result<()>
{
    let mut pair = Pair::new().await;
    super::directory_push_tests::negotiate(&mut pair);
    let endpoint = iroh::SecretKey::generate().public();
    pair.stores[0].advertise_direct(
        iroh::EndpointAddr::new(endpoint).with_ip_addr("127.0.0.1:49152".parse()?),
    )?;
    pair.pump();
    pair.stores[1].direct_allowed(endpoint)?;
    let group = pair.group();
    let base = pair.stores[1].transport_receipt(&group, false)?;
    pair.stores[0].transport_confirm(&group, false, Some(&base))?;
    pair.send(vec![])?;
    let sender_id = pair.stores[0].local_node_id().to_owned();
    let [sender, mut receiver] = pair.stores;
    let revision = receiver.watch_revision()?;
    let (authority, requests) = crate::sync::test_http::service(vec![
        (403, vec![], ""),
        (409, vec![], ""),
        (204, vec![], ""),
        (0, vec![], ""),
    ])
    .await;
    receiver.transport_relay = Some(authority);
    let next = receiver.data_next(&group)?;
    let receiver = Arc::new(Mutex::new(receiver));
    let target_group = group.clone();
    let result = session::push(
        Arc::new(Mutex::new(sender)),
        &group,
        &mut Prepared::default(),
        |batch| async move {
            for _ in 0..4 {
                let peer = session::Peer::ObservedEndpoint(
                    endpoint,
                    crate::sync::health::TransportPath::DirectQuic,
                );
                assert!(
                    session::accept(receiver.clone(), peer, &batch)
                        .await
                        .is_err()
                );
                assert_eq!(receiver.lock().unwrap().data_next(&target_group)?, next);
            }
            anyhow::bail!("no receiver receipt")
        },
    )
    .await;
    assert!(result.is_err());
    let calls = tokio::time::timeout(std::time::Duration::from_secs(3), requests).await??;
    assert_eq!(calls.len(), 4);
    for (head, bytes) in calls {
        assert!(head.starts_with("GET /v1/configuration/admission "));
        assert!(head.contains(&format!("x-gent-revision: {revision}\r\n")));
        assert!(head.contains(&format!("x-gent-peers: {sender_id}\r\n")));
        assert!(bytes.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn legacy_configuration_streams_recover_while_signed_data_is_suspended() -> Result<()> {
    let pair = Pair::new().await;
    let [owner, replica] = pair.stores;
    let suspended = owner.identity.state(&owner.db)?.set_node_suspended(
        &*owner.identity.signing_owner(&owner.db)?,
        replica.local_node_id(),
        true,
        now() as u64,
    )?;
    owner.identity.apply(&owner.db, suspended.clone())?;
    replica.identity.apply(&replica.db, suspended)?;
    for s in [&owner, &replica] {
        let streams = s.sync_streams()?;
        assert!(!streams.is_empty());
        for stream in streams {
            assert!(stream.configuration);
            s.stream_scope(&stream)?;
        }
    }
    assert!(
        owner
            .transport_scope(&[replica.local_node_id().to_owned()])
            .is_err()
    );
    assert!(replica.watch_revision().is_err());
    Ok(())
}

#[tokio::test]
async fn migration_requires_a_bound_relay_for_every_data_scope() -> Result<()> {
    let pair = Pair::new().await;
    let owner = config::read_private(&pair.homes[0].path().join("owner.key"))?;
    let [mut carrier, replica] = pair.stores;
    let peers = [replica.local_node_id().to_string()];
    assert!(carrier.transport_relay.is_none());
    carrier.transport_scope(&[])?;
    carrier.transport_scope(&peers)?;

    carrier.prepare_configuration_log(&owner)?;
    let migration = carrier.configuration_log_migration()?.unwrap();
    carrier.accept_configuration_commit(&migration)?;
    let (shared, _) = crate::sync::test_http::server(vec![]).await;
    for relay in [None, Some(shared)] {
        carrier.transport_relay = relay;
        for participants in [&[][..], &peers[..]] {
            let error = carrier.transport_scope(participants).err().unwrap();
            assert!(error.to_string().contains("node-bound service relay"));
        }
        assert!(carrier.sync_streams()?.iter().all(|s| !s.configuration));
        assert!(carrier.configuration_log_head()?.is_some());
    }
    Ok(())
}

#[tokio::test]
async fn returning_quic_peer_fetches_signed_policy_even_when_contact_is_refused() -> Result<()> {
    use crate::{configuration_log::ConfigurationRelay, sync::test_http};
    use futures_util::FutureExt;
    use iroh::{Endpoint, EndpointAddr, endpoint::ConnectionError};
    use std::time::Duration;
    use tokio::time::timeout;

    let mut pair = Pair::new().await;
    let target = pair.stores[1].local_node_id().to_owned();
    pair.owner(
        0,
        OwnerOp::DelegateConfiguration {
            node_id: target.clone(),
            allow: false,
        },
    )?;
    pair.pump();
    let owner = config::read_private(&pair.homes[0].path().join("owner.key"))?;
    pair.stores[0].prepare_configuration_log(&owner)?;
    let migration = pair.stores[0].configuration_log_migration()?.unwrap();
    for store in &mut pair.stores {
        store.accept_configuration_commit(&migration)?;
    }
    super::directory_push_tests::negotiate(&mut pair);
    let health = pair.stores.each_ref().map(|s| s.sync_health.clone());
    let stores = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let a = Direct::start(stores[0].clone(), health[0].clone())
        .await?
        .unwrap();
    let b = Direct::start(stores[1].clone(), health[1].clone())
        .await?
        .unwrap();
    a.advertise(stores[0].clone()).await?;
    b.advertise(stores[1].clone()).await?;
    pump(&stores);

    let proposal = |s: &mut Store, suspended| -> Result<_> {
        let request = Uuid::now_v7().to_string();
        s.execute(Request::Owner {
            credential: owner.clone(),
            action: OwnerOp::Configure {
                request_id: request.clone(),
                edit: ConfigurationEdit::SetNodeSuspended {
                    node_id: target.clone(),
                    suspended,
                    at_revision: None,
                },
            },
        })?;
        s.prepare_configuration_proposal(&request)
    };
    let (pause, paused, resume, resumed) = {
        let mut s = stores[0].lock().unwrap();
        let pause = proposal(&mut s, true)?;
        let paused = s.accept_configuration_commit(&pause)?.head;
        let resume = proposal(&mut s, false)?;
        // A newer ordered resume will be visible to the returning target,
        // while the other endpoint still holds the signed suspension.
        let resumed = gent_crypto::configuration_log::verify(&resume)?.head;
        (pause, paused, resume, resumed)
    };
    let status = |sequence, suspended: bool| {
        serde_json::to_vec(&json!({
            "node_id":target,"generation":sequence,"sequence":sequence,
            "suspended":suspended,"data_allowed":!suspended
        }))
    };
    let (relay, requests) = test_http::service(vec![
        (200, serde_json::to_vec(&paused)?, ""),
        (200, serde_json::to_vec(&pause)?, ""),
        (
            200,
            status(paused.sequence, true)?,
            "X-Gent-Suspension: 1\r\n",
        ),
        (200, serde_json::to_vec(&resumed)?, ""),
        (200, serde_json::to_vec(&resume)?, ""),
        (
            200,
            status(resumed.sequence, false)?,
            "X-Gent-Suspension: 1\r\n",
        ),
        (200, serde_json::to_vec(&resumed)?, ""),
    ])
    .await;
    stores[1].lock().unwrap().transport_relay = Some(relay.clone());
    let configuration = ConfigurationRelay::from_relay(relay);
    let address = EndpointAddr::new(a.endpoint().id()).with_ip_addr(std::net::SocketAddr::from((
        [127, 0, 0, 1],
        a.endpoint().bound_sockets()[0].port(),
    )));
    let refused = |ep: Endpoint| {
        let address = address.clone();
        async move {
            let conn = ep.connect(address, b"gent/mls-stream/2").await?;
            let ConnectionError::ApplicationClosed(reason) = conn.closed().await else {
                anyhow::bail!("expected a QUIC application close");
            };
            Ok::<_, anyhow::Error>((reason.error_code.into_inner(), reason.reason))
        }
    };
    let bound = Duration::from_secs(3);
    let unknown = Endpoint::builder(iroh::endpoint::presets::Minimal)
        .clear_address_lookup()
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")?
        .relay_mode(iroh::RelayMode::Disabled)
        .bind()
        .await?;
    let (code, reason) = timeout(bound, refused(unknown)).await??;
    assert_eq!(
        (code, reason.as_ref()),
        (1, b"unrecognized node".as_slice())
    );
    assert!(
        health[0]
            .configuration_contact
            .notified()
            .now_or_never()
            .is_none()
    );

    for (changed, expected) in [(true, &paused), (true, &resumed), (false, &resumed)] {
        let (code, reason) = timeout(bound, refused(b.endpoint().clone())).await??;
        assert_eq!(code, 0x474e01);
        assert_eq!(
            &reason[..],
            b"peer recorded suspension; refresh signed configuration"
        );
        for local in &health {
            timeout(bound, local.configuration_contact.notified()).await?;
        }
        assert_eq!(configuration.sync_once(stores[1].clone()).await?, changed);
        let returning = stores[1].lock().unwrap();
        assert_eq!(returning.configuration_log_head()?.as_ref(), Some(expected));
        assert_eq!(
            returning.identity.state(&returning.db)?.state().nodes[&target].suspended,
            expected == &paused
        );
    }
    assert_eq!(requests.await?.len(), 7);
    assert_eq!(
        health[0].snapshot()["direct_traffic"]["connections_opened"],
        0
    );
    assert_eq!(
        health[0].snapshot()["direct_traffic"]["received_packet_bytes"],
        0
    );

    // Simulate conflicting ownership, then replacement of a previously valid
    // pin. Neither endpoint is entitled to a node-specific explanation.
    let returning_id = b.endpoint().id().to_string();
    stores[0]
        .lock()
        .unwrap()
        .db
        .execute("UPDATE direct_local SET endpoint=?1", [&returning_id])?;
    let generic = (1, b"unrecognized node".as_slice());
    let (code, reason) = timeout(bound, refused(b.endpoint().clone())).await??;
    assert_eq!((code, reason.as_ref()), generic);
    {
        let s = stores[0].lock().unwrap();
        s.db.execute(
            "UPDATE direct_local SET endpoint=?1",
            [a.endpoint().id().to_string()],
        )?;
        s.db.execute(
            "UPDATE direct_peers SET endpoint=?1 WHERE peer=?2",
            params![iroh::SecretKey::generate().public().to_string(), target],
        )?;
    }
    let (code, reason) = timeout(bound, refused(b.endpoint().clone())).await??;
    assert_eq!((code, reason.as_ref()), generic);
    assert!(
        health[0]
            .configuration_contact
            .notified()
            .now_or_never()
            .is_none()
    );
    Ok(())
}
