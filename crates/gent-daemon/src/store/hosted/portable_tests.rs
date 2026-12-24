use super::test_support::Pair;
use super::*;

fn owner(pair: &mut Pair, action: OwnerOp) -> Value {
    try_owner(pair, action).unwrap()
}
fn try_owner(pair: &mut Pair, action: OwnerOp) -> Result<Value> {
    pair.parent.execute(Request::Owner {
        credential: config::read_private(&pair.homes[0].path().join("owner.key"))?,
        action,
    })
}
fn call(pair: &mut Pair, index: usize, action: AgentOp) -> Result<Value> {
    pair.parent.execute(if index == 0 {
        Request::Agent {
            credential: pair.keys[index].clone(),
            action,
        }
    } else {
        Request::HostedAgent {
            epoch: None,
            node_id: pair.child.identity.node.id().into(),
            gateway_credential: config::read_private(&pair.homes[1].path().join("owner.key"))?,
            credential: pair.keys[index].clone(),
            action,
        }
    })
}
fn fixture() -> Pair {
    let mut pair = Pair::new();
    let node = pair.child.identity.node.id().to_owned();
    let home = pair.homes[1].path().to_owned();
    let parent = pair.parent.identity.node.id().to_owned();
    owner(
        &mut pair,
        OwnerOp::PrepareHostedNode {
            node_id: node.clone(),
            home,
        },
    );
    owner(
        &mut pair,
        OwnerOp::Configure {
            request_id: uuid::Uuid::new_v4().to_string(),
            edit: ConfigurationEdit::HostNode {
                node_id: node.clone(),
                parent,
            },
        },
    );
    owner(
        &mut pair,
        OwnerOp::WebLease {
            node_id: node,
            seconds: 20,
        },
    );
    pair
}
fn sent(pair: &mut Pair) -> String {
    let target = pair.agents[0].clone();
    call(
        pair,
        1,
        AgentOp::RequestReply {
            recipient: target,
            request_id: uuid::Uuid::now_v7().to_string(),
            text: "portable request".into(),
            files: vec![],
            file_ids: vec![],
        },
    )
    .unwrap()["turn_id"]
        .as_str()
        .unwrap()
        .into()
}

#[test]
fn dashboard_restore_rewinds_only_hosted_boards_and_their_replication_cursors() -> Result<()> {
    let mut pair = fixture();
    let web = pair.child.identity.node.id().to_owned();
    let define = |title: &str| AgentOp::DashboardDefine {
        expected_revision: 0,
        board: serde_json::from_value(json!({"title":title, "widgets":[
            {"id":"status","kind":"link","label":"Status","value":"https://example.org/status"},
            {"id":"data","kind":"scatter","label":"Data","value":[[1,2]],"unit":"kg","x_unit":"s"}
        ]}))
        .unwrap(),
    };
    call(&mut pair, 0, define("native"))?;
    let initial = snapshot::export(pair.homes[0].path(), &web)?;
    assert!(
        serde_json::to_value(&initial)?["tables"]
            .get("dashboards")
            .is_none()
    );
    let mutation = define("hosted");
    call(&mut pair, 1, mutation.clone())?;
    let published = snapshot::export(pair.homes[0].path(), &web)?;
    // V9/V10 restore the raw checkpoint cell and validate its ordinary Text
    // widget. A replacement carrier can export those same fields again.
    let tables = serde_json::to_value(&published)?;
    let cell = tables["tables"]["dashboards"]["rows"][0][2]["value"]
        .as_str()
        .unwrap();
    let stored = serde_json::from_str::<Value>(cell)?;
    assert_eq!(stored["widgets"][1]["kind"], "events");
    assert!(stored["widgets"][1].get("x_unit").is_none());
    assert_eq!(stored["widgets"][0]["kind"], "text");
    assert_eq!(stored["widgets"][0]["unit"], "↗ web link");
    assert_eq!(stored["widgets"][0]["value"], "https://example.org/status");
    call(&mut pair, 1, mutation.clone())?;
    assert_eq!(
        snapshot::export(pair.homes[0].path(), &web)?.revision,
        published.revision
    );
    assert_eq!(
        owner(&mut pair, OwnerOp::Dashboards { after: None })["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    owner(
        &mut pair,
        OwnerOp::WebCommit {
            epoch: None,
            node_id: web.clone(),
            revision: published.revision,
        },
    );
    assert_eq!(
        owner(&mut pair, OwnerOp::Dashboards { after: None })["rows"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    call(
        &mut pair,
        1,
        AgentOp::DashboardDelete {
            expected_revision: 1,
        },
    )?;
    let tombstone = snapshot::export(pair.homes[0].path(), &web)?;
    let restore = |pair: &mut Pair, snap: &snapshot::Snapshot| -> Result<()> {
        let tx = pair.parent.db.transaction()?;
        snapshot::restore(&tx, snap, &pair.state, &web)?;
        tx.commit()?;
        Ok(())
    };
    for id in &pair.agents[..2] {
        pair.parent.db.execute(
            "INSERT INTO dashboard_sent(peer,agent,revision,event) VALUES('test',?1,2,'queued')",
            [id],
        )?;
    }
    restore(&mut pair, &published)?;
    let restored = call(&mut pair, 1, AgentOp::DashboardGet)?;
    assert_eq!(restored["board"]["title"], "hosted");
    assert_eq!(restored["board"]["widgets"][0]["kind"], "link");
    assert_eq!(
        restored["board"]["widgets"][1],
        json!({
            "id":"data","kind":"scatter","label":"Data","value":[[1,2]],"unit":"kg","x_unit":"s"
        })
    );
    assert_eq!(call(&mut pair, 1, mutation)?["revision"], 1);
    let retained: String =
        pair.parent
            .db
            .query_row("SELECT agent FROM dashboard_sent", [], |r| r.get(0))?;
    assert_eq!(retained, pair.agents[0]);
    restore(&mut pair, &tombstone)?;
    assert_eq!(
        call(&mut pair, 1, AgentOp::DashboardGet)?,
        json!({"revision":2,"board":null})
    );
    let mut foreign = serde_json::to_value(&published)?;
    foreign["tables"]["dashboards"]["rows"][0][0]["value"] = json!(pair.agents[0]);
    assert!(restore(&mut pair, &serde_json::from_value(foreign)?).is_err());
    let mut malformed = serde_json::to_value(&published)?;
    malformed["tables"]["dashboards"]["rows"][0][2]["value"] =
        json!(r#"{"title":"bad","widgets":[]}"#);
    assert!(restore(&mut pair, &serde_json::from_value(malformed)?).is_err());
    assert_eq!(call(&mut pair, 1, AgentOp::DashboardGet)?["revision"], 2);
    // An original V1 checkpoint has no dashboards entry; restore treats it
    // as an empty set for this logical web node.
    restore(&mut pair, &initial)?;
    assert_eq!(
        call(&mut pair, 1, AgentOp::DashboardGet)?,
        json!({"revision":0,"board":null})
    );
    assert_eq!(
        call(&mut pair, 0, AgentOp::DashboardGet)?["board"]["title"],
        "native"
    );
    Ok(())
}

#[test]
fn secret_handoff_from_hosted_sender_waits_for_checkpoint() -> Result<()> {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let checkpoint = OwnerOp::WebCheckpoint {
        node_id: node.clone(),
    };
    let before = owner(&mut pair, checkpoint.clone())["revision"]
        .as_u64()
        .unwrap();
    let recipient = pair.agents[0].clone();
    let armor = age::encrypt_and_armor(&age::x25519::Identity::generate().to_public(), b"test")?;
    let sent = call(
        &mut pair,
        1,
        AgentOp::SecretSend {
            recipient,
            request_id: uuid::Uuid::now_v7().to_string(),
            armor: armor.clone(),
        },
    )?;
    let read = AgentOp::SecretRead {
        message_id: sent["message_id"].as_str().unwrap().into(),
    };
    assert!(call(&mut pair, 0, read.clone()).is_err());
    let revision = owner(&mut pair, checkpoint)["revision"].as_u64().unwrap();
    assert!(revision > before);
    owner(
        &mut pair,
        OwnerOp::WebCommit {
            node_id: node,
            epoch: None,
            revision,
        },
    );
    assert_eq!(call(&mut pair, 0, read)?["armor"], armor);
    Ok(())
}

#[test]
fn native_message_after_idle_marks_web_checkpoint_once() {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let saved = snapshot::export(pair.homes[0].path(), &node).unwrap();
    let checkpoint = OwnerOp::WebCheckpoint {
        node_id: node.clone(),
    };
    let before = owner(&mut pair, checkpoint.clone())["revision"]
        .as_u64()
        .unwrap();
    pair.parent
        .db
        .execute(
            "UPDATE hosted_checkpoints SET lease_until=0 WHERE node=?1",
            [&node],
        )
        .unwrap();
    let send = AgentOp::Send {
        recipient: pair.agents[1].clone(),
        request_id: uuid::Uuid::now_v7().to_string(),
        text: "arrived while web carrier idle".into(),
        files: vec![],
        file_ids: vec![],
    };
    let first = call(&mut pair, 0, send.clone()).unwrap();
    assert_eq!(
        call(&mut pair, 0, send).unwrap()["message_id"],
        first["message_id"]
    );
    let state = owner(&mut pair, checkpoint);
    assert_eq!(state["revision"], before + 1);
    assert_eq!(state["lease_until"], 0);
    assert!(call(&mut pair, 1, AgentOp::Inbox).is_err());
    // A native arrival newer than the checkpoint survives repeated restore.
    for _ in 0..2 {
        let tx = pair.parent.db.transaction().unwrap();
        snapshot::restore(&tx, &saved, &pair.state, &node).unwrap();
        tx.commit().unwrap();
        let s = pair
            .parent
            .network_session(&pair.parent.db, pair.state.clone());
        assert_eq!(s.local_volume(&pair.agents[1]).unwrap().unwrap().total, 1);
    }
}

#[test]
fn checkpoint_withholds_local_delivery_until_committed_and_preserves_native_credentials() {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let message = sent(&mut pair);
    assert!(
        call(&mut pair, 0, AgentOp::Inbox)
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    let snapshot = snapshot::export(pair.homes[0].path(), &node).unwrap();
    let encoded = serde_json::to_string(&snapshot).unwrap();
    assert!(!encoded.contains(&hash(&pair.keys[0])));
    assert!(encoded.contains(&hash(&pair.keys[1])));
    owner(
        &mut pair,
        OwnerOp::WebCommit {
            epoch: None,
            node_id: node,
            revision: snapshot.revision,
        },
    );
    let inbox = call(&mut pair, 0, AgentOp::Inbox).unwrap();
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], message);
    let tx = pair.parent.db.transaction().unwrap();
    snapshot::restore(&tx, &snapshot, &pair.state, &snapshot.node).unwrap();
    tx.commit().unwrap();
    assert_eq!(
        call(&mut pair, 0, AgentOp::Identity).unwrap()["agent"]["id"],
        pair.agents[0]
    );
}

#[test]
fn takeover_restores_committed_request_and_discards_unpublished_send() {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let committed = sent(&mut pair);
    let counts = |pair: &Pair| {
        let s = pair
            .parent
            .network_session(&pair.parent.db, pair.state.clone());
        pair.agents
            .each_ref()
            .map(|id| s.local_volume(id).unwrap().unwrap_or_default().total)
    };
    assert_eq!(counts(&pair), [0, 0, 0]);
    let usage = |pair: &Pair| {
        pair.parent
            .network_session(&pair.parent.db, pair.state.clone())
            .usage_stats_export()
            .unwrap()
    };
    assert_eq!(usage(&pair).outbound.messages, 0);
    let snapshot = snapshot::export(pair.homes[0].path(), &node).unwrap();
    owner(
        &mut pair,
        OwnerOp::WebCommit {
            epoch: None,
            node_id: node.clone(),
            revision: snapshot.revision,
        },
    );
    assert_eq!(usage(&pair).outbound.messages, 1);
    assert_eq!(usage(&pair).senders[0].chat_id, pair.agents[1]);
    assert_eq!(counts(&pair), [1, 1, 0]);
    owner(
        &mut pair,
        OwnerOp::WebCommit {
            epoch: None,
            node_id: node.clone(),
            revision: snapshot.revision,
        },
    );
    assert_eq!(usage(&pair).outbound.messages, 1);
    let unpublished = sent(&mut pair);
    assert_eq!(counts(&pair), [1, 1, 0]);
    let tx = pair.parent.db.transaction().unwrap();
    snapshot::restore(&tx, &snapshot, &pair.state, &snapshot.node).unwrap();
    tx.commit().unwrap();
    assert_eq!(counts(&pair), [1, 1, 0]);
    assert_eq!(
        pair.parent
            .db
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE id=?1",
                [unpublished],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
        0
    );
    assert_eq!(
        pair.parent
            .db
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE id=?1",
                [committed],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
        1
    );
    assert_eq!(usage(&pair).outbound.messages, 1);
}

#[test]
fn expired_local_lease_rejects_web_mutations_without_affecting_native_chats() {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    owner(
        &mut pair,
        OwnerOp::WebLease {
            node_id: node.clone(),
            seconds: 0,
        },
    );
    assert!(call(&mut pair, 1, AgentOp::Identity).is_err());
    assert!(call(&mut pair, 0, AgentOp::Identity).is_ok());
    assert!(snapshot::export(pair.homes[0].path(), &node).is_err());
}

#[test]
fn replacing_a_grant_fences_queued_requests_restore_and_checkpoint_completion() {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let home = pair.homes[1].path().to_owned();
    let grant = |epoch, expires_at| OwnerOp::WebGrant {
        node_id: node.clone(),
        epoch,
        expires_at,
    };
    let deadline = || (now() + 20) as u64;
    owner(&mut pair, grant(7, deadline()));
    let snapshot = snapshot::export_for_epoch(pair.homes[0].path(), &node, 7).unwrap();
    let checkpoint = home.join("epoch-test.json");
    config::write_private(&checkpoint, &serde_json::to_vec(&snapshot).unwrap()).unwrap();
    let restore = |epoch| OwnerOp::RestoreWebNode {
        node_id: node.clone(),
        home: home.clone(),
        checkpoint: checkpoint.clone(),
        epoch,
    };
    let commit = |epoch| OwnerOp::WebCommit {
        node_id: node.clone(),
        revision: snapshot.revision,
        epoch,
    };
    let credential = pair.keys[1].clone();
    let gateway = config::read_private(&home.join("owner.key")).unwrap();
    let request = |epoch, action| Request::HostedAgent {
        node_id: node.clone(),
        gateway_credential: gateway.clone(),
        credential: credential.clone(),
        epoch,
        action,
    };
    let successor_deadline = deadline();
    owner(&mut pair, grant(8, successor_deadline));
    assert!(try_owner(&mut pair, grant(7, deadline())).is_err());
    assert!(try_owner(&mut pair, grant(7, 0)).is_err());
    assert!(
        try_owner(
            &mut pair,
            OwnerOp::WebLease {
                node_id: node.clone(),
                seconds: 25
            }
        )
        .is_err()
    );
    for stale in [None, Some(7)] {
        assert!(
            pair.parent
                .execute(request(stale, AgentOp::Identity))
                .is_err()
        );
        assert!(try_owner(&mut pair, commit(stale)).is_err());
        assert!(try_owner(&mut pair, restore(stale)).is_err());
    }
    assert!(snapshot::export_for_epoch(pair.homes[0].path(), &node, 7).is_err());
    assert!(snapshot::export(pair.homes[0].path(), &node).is_err());
    owner(&mut pair, restore(Some(8)));
    assert!(try_owner(&mut pair, restore(Some(8))).is_err());
    assert_eq!(
        owner(&mut pair, commit(Some(8)))["lease_until"],
        successor_deadline
    );
    pair.parent
        .execute(request(Some(8), AgentOp::Identity))
        .unwrap();
    owner(&mut pair, grant(8, 0));
    assert!(try_owner(&mut pair, grant(8, deadline())).is_err());
    assert!(
        pair.parent
            .execute(request(Some(8), AgentOp::Inbox))
            .is_err()
    );
    assert!(call(&mut pair, 0, AgentOp::Inbox).is_ok());
}

#[test]
fn expired_grant_rpc_and_restart_cannot_reopen_a_closed_epoch() {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let grant = |epoch, expires_at| OwnerOp::WebGrant {
        node_id: node.clone(),
        epoch,
        expires_at,
    };
    let unix = now() as u64;
    assert!(try_owner(&mut pair, grant(4, unix)).is_err());
    assert!(try_owner(&mut pair, grant(4, unix + 60)).is_err());
    let lease = owner(&mut pair, grant(4, unix + 20));
    assert_eq!(lease["lease_until"], unix + 20);
    // The passive socket can obtain fresh authority for this same epoch after
    // natural expiry. Explicit release and daemon restart close it permanently.
    pair.parent
        .db
        .execute(
            "UPDATE hosted_checkpoints SET lease_until=?1 WHERE node=?2",
            params![unix - 1, node],
        )
        .unwrap();
    assert!(snapshot::export_for_epoch(pair.homes[0].path(), &node, 4).is_err());
    owner(&mut pair, grant(4, unix + 20));
    pair.parent = Store::open(pair.homes[0].path()).unwrap();
    assert!(try_owner(&mut pair, grant(4, unix + 20)).is_err());
    assert!(snapshot::export_for_epoch(pair.homes[0].path(), &node, 4).is_err());
    owner(&mut pair, grant(5, unix + 20));
    snapshot::export_for_epoch(pair.homes[0].path(), &node, 5).unwrap();
}

#[test]
fn rejected_message_receipt_does_not_require_a_message_row() {
    let pair = fixture();
    let state = pair.parent.identity.state(&pair.parent.db).unwrap();
    let session = pair.parent.network_session(&pair.parent.db, state);
    session
        .gate_web_event(
            &uuid::Uuid::new_v4().to_string(),
            &crate::messages::Event::Receipt {
                message_id: uuid::Uuid::new_v4().to_string(),
                delivered: false,
            },
        )
        .unwrap();
}

#[test]
fn portable_attachments_on_one_carrier_wait_for_storage_before_publication() -> Result<()> {
    use gent_protocol::file_objects::IncomingFile;
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    for (sender, recipient) in [(0, 1), (1, 0), (1, 2)] {
        let imported = call(
            &mut pair,
            sender,
            AgentOp::FileReceiveData {
                file: IncomingFile {
                    request_id: uuid::Uuid::now_v7().to_string(),
                    source_id: "a".repeat(64),
                    name: "proof.bin".into(),
                    media_type: "application/octet-stream".into(),
                },
                bytes: zeroize::Zeroizing::new(vec![0x5a; 60_683]),
            },
        )?;
        let source = imported["file"]["id"].as_str().unwrap();
        if sender == 0 {
            assert!(pair.parent.file_transfer(source)?.is_none());
            assert!(pair.parent.file_upload(source, 0).is_err());
        } else {
            assert!(pair.parent.file_uploaded(source, &[0])?);
        }
        let target = pair.agents[recipient].clone();
        let sent = call(
            &mut pair,
            sender,
            AgentOp::Send {
                recipient: target,
                request_id: uuid::Uuid::now_v7().to_string(),
                text: "local transfer".into(),
                files: vec![],
                file_ids: vec![source.into()],
            },
        )?;
        let mid = sent["message_id"].as_str().unwrap();
        let id: String = pair.parent.db.query_row(
            "SELECT object_id FROM agent_files WHERE message=?1",
            [mid],
            |row| row.get(0),
        )?;
        assert_ne!(id, source);
        assert!(pair.parent.file_jobs()?.contains(&id));
        assert!(matches!(
            pair.parent.file_transfer(&id)?.unwrap().kind,
            FileJob::PublishLocal
        ));
        assert!(snapshot::export(pair.homes[0].path(), &node).is_err());
        let read = || AgentOp::FileRead {
            file_id: id.clone(),
            chunk_index: 0,
        };
        if sender == 1 {
            assert!(call(&mut pair, recipient, read()).is_err());
        }
        assert!(pair.parent.file_upload(&id, 0).is_ok());
        assert!(pair.parent.file_uploaded(&id, &[0])?);
        assert!(pair.parent.file_transfer(&id)?.is_none());
        let checkpoint = snapshot::export(pair.homes[0].path(), &node)?;
        if sender == 1 {
            assert!(call(&mut pair, recipient, read()).is_err());
        }
        owner(
            &mut pair,
            OwnerOp::WebCommit {
                epoch: None,
                node_id: node.clone(),
                revision: checkpoint.revision,
            },
        );
        assert_eq!(call(&mut pair, recipient, read())?["byte_length"], 60_683);
    }
    Ok(())
}

#[test]
fn file_checkpoint_waits_for_upload_and_retains_grant_without_native_bytes() {
    use gent_protocol::file_objects::IncomingFile;
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let bytes = b"synthetic portable file".to_vec();
    let result = call(
        &mut pair,
        1,
        AgentOp::FileReceiveData {
            file: IncomingFile {
                request_id: uuid::Uuid::now_v7().to_string(),
                name: "proof.txt".into(),
                media_type: "text/plain".into(),
                source_id: "a".repeat(64),
            },
            bytes: zeroize::Zeroizing::new(bytes),
        },
    )
    .unwrap();
    let id = result["file"]["id"].as_str().unwrap();
    assert!(snapshot::export(pair.homes[0].path(), &node).is_err());
    assert!(pair.parent.file_jobs().unwrap().iter().any(|job| job == id));
    assert!(pair.parent.file_upload(id, 0).is_ok());
    assert!(pair.parent.file_uploaded(id, &[0]).unwrap());
    assert!(pair.parent.file_transfer(id).unwrap().is_none());
    pair.parent
        .db
        .execute(
            "UPDATE file_objects SET incomplete_until=?2 WHERE id=?1",
            params![id, now() - 1],
        )
        .unwrap();
    let checkpoint = snapshot::export(pair.homes[0].path(), &node).unwrap();
    let encoded = serde_json::to_string(&checkpoint).unwrap();
    assert!(!encoded.contains("synthetic portable file"));
    assert!(encoded.contains(id));
    let tx = pair.parent.db.transaction().unwrap();
    snapshot::restore(&tx, &checkpoint, &pair.state, &node).unwrap();
    tx.commit().unwrap();
    assert!(pair.parent.db.query_row("SELECT incomplete_until>?2 AND incomplete_until<=expires_at FROM file_objects WHERE id=?1",
        params![id,now()], |r|r.get::<_,bool>(0)).unwrap());
    assert_eq!(
        pair.parent
            .db
            .query_row(
                "SELECT COUNT(*) FROM agent_files WHERE object_id=?1 AND agent=?2",
                params![id, pair.agents[1]],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn directory_publishes_only_committed_generations_and_restore_removes_orphans() {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let snapshot = snapshot::export(pair.homes[0].path(), &node).unwrap();
    owner(
        &mut pair,
        OwnerOp::WebCommit {
            epoch: None,
            node_id: node.clone(),
            revision: snapshot.revision,
        },
    );
    let tree = |pair: &Pair| {
        let state = pair.parent.identity.state(&pair.parent.db).unwrap();
        pair.parent
            .network_session(&pair.parent.db, state)
            .directory_snapshot()
            .unwrap()
    };
    let committed_tree = tree(&pair);
    let old = call(&mut pair, 1, AgentOp::Identity).unwrap();
    call(
        &mut pair,
        1,
        AgentOp::Rename {
            name: "uncommitted-name".into(),
            expected_generation: 1,
        },
    )
    .unwrap();
    let published = {
        let state = pair.parent.identity.state(&pair.parent.db).unwrap();
        let session = pair.parent.network_session(&pair.parent.db, state);
        session
            .published_registration(&pair.agents[1], &node)
            .unwrap()
            .unwrap()
    };
    assert_eq!(published.generation, 1);
    assert_eq!(published.name, old["agent"]["name"]);
    assert_eq!(tree(&pair), committed_tree);
    let credential = config::secret();
    let extra = pair
        .parent
        .execute(Request::HostedAgent {
            epoch: None,
            node_id: node.clone(),
            gateway_credential: config::read_private(&pair.homes[1].path().join("owner.key"))
                .unwrap(),
            credential,
            action: AgentOp::Register {
                name: "uncommitted-chat".into(),
                provider: "test".into(),
            },
        })
        .unwrap()["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let state = pair.parent.identity.state(&pair.parent.db).unwrap();
    assert!(
        pair.parent
            .network_session(&pair.parent.db, state)
            .published_registration(&extra, &node)
            .unwrap()
            .is_none()
    );
    assert_eq!(tree(&pair), committed_tree);
    let tx = pair.parent.db.transaction().unwrap();
    snapshot::restore(&tx, &snapshot, &pair.state, &node).unwrap();
    tx.commit().unwrap();
    assert_eq!(tree(&pair), committed_tree);
    assert_eq!(
        pair.parent
            .db
            .query_row("SELECT COUNT(*) FROM agents WHERE id=?1", [extra], |r| r
                .get::<_, u64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        call(&mut pair, 1, AgentOp::Identity).unwrap()["agent"]["name"],
        old["agent"]["name"]
    );
}

#[test]
fn downgrade_blocks_hosting_and_takeover_but_allows_lease_release() -> Result<()> {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let home = pair.homes[1].path().to_owned();
    std::fs::remove_file(pair.homes[0].path().join("test-entitlement"))?;
    // The pre-downgrade carrier still has a valid local grant and gateway credential.
    assert!(
        call(&mut pair, 1, AgentOp::Inbox)
            .unwrap_err()
            .to_string()
            .contains("Gent Pro")
    );
    call(&mut pair, 0, AgentOp::Inbox)?;
    for action in [
        OwnerOp::PrepareHostedNode {
            node_id: node.clone(),
            home,
        },
        OwnerOp::WebLease {
            node_id: node.clone(),
            seconds: 20,
        },
        OwnerOp::WebGrant {
            node_id: node.clone(),
            epoch: 1,
            expires_at: now() as u64 + 20,
        },
    ] {
        assert!(
            try_owner(&mut pair, action)
                .unwrap_err()
                .to_string()
                .contains("Gent Pro")
        );
    }
    assert!(
        snapshot::export(pair.homes[0].path(), &node)
            .err()
            .expect("checkpoint export must require Pro")
            .to_string()
            .contains("Gent Pro")
    );
    try_owner(
        &mut pair,
        OwnerOp::WebLease {
            node_id: node,
            seconds: 0,
        },
    )?;
    Ok(())
}

#[test]
fn dashboard_publication_checkpoint_restores_exact_content_and_retry() -> Result<()> {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let html = "<section>测量</section>".repeat(2000);
    let op = AgentOp::DashboardPublish {
        expected_revision: 0,
        title: "Hosted".into(),
        file_id: None,
        html: Some(html.clone()),
        actions: None,
    };
    let receipt = call(&mut pair, 1, op.clone())?;
    let checkpoint = snapshot::export(pair.homes[0].path(), &node)?;
    let wire = serde_json::to_value(&checkpoint)?;
    assert_eq!(wire["version"], 2);
    assert_eq!(
        wire["tables"]["dashboard_publications"]["rows"][0][3]["value"].as_str(),
        Some(html.as_str())
    );
    call(
        &mut pair,
        1,
        AgentOp::DashboardDelete {
            expected_revision: 1,
        },
    )?;
    let restore = |pair: &mut Pair, snapshot: &snapshot::Snapshot| -> Result<()> {
        let tx = pair.parent.db.unchecked_transaction()?;
        snapshot::restore(&tx, snapshot, &pair.state, &node)?;
        tx.commit()?;
        Ok(())
    };
    let mut corrupt = wire;
    corrupt["tables"]["dashboard_publications"]["rows"][0][3]["value"] = "changed".into();
    assert!(restore(&mut pair, &serde_json::from_value(corrupt)?).is_err());
    assert!(call(&mut pair, 1, AgentOp::DashboardGet)?["board"].is_null());
    restore(&mut pair, &checkpoint)?;
    assert_eq!(
        call(&mut pair, 1, AgentOp::DashboardGet)?["board"]["html"].as_str(),
        Some(html.as_str())
    );
    assert_eq!(call(&mut pair, 1, op)?, receipt);
    Ok(())
}

#[test]
fn dashboard_grant_survives_checkpoint_and_only_edits_published_document() -> Result<()> {
    use gent_protocol::dashboard::{GrantAdmin, GrantOp};
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let agent = uuid::Uuid::parse_str(&pair.agents[1])?;
    let foreign = uuid::Uuid::parse_str(&pair.agents[0])?;
    let secret = config::secret();
    let verifier = crate::store::grant_verifier(&pair.parent.config.cluster.id, agent, &secret)?;
    let actions = json!([{"id":"inspect","label":"Inspect","message":"Report failures."}]);
    let publish = |revision, html: &str| {
        serde_json::from_value(
            json!({"op":"dashboard_publish","expected_revision":revision,
        "title":"Metrics","html":html,"actions":actions}),
        )
        .unwrap()
    };
    let grant = |expected_revision| OwnerOp::DashboardGrant {
        agent,
        action: GrantAdmin::Issue {
            expected_revision,
            verifier: verifier.clone(),
        },
    };
    let delegated = |who, key: &str, action| Request::DashboardDelegate {
        agent: who,
        secret: key.to_owned(),
        action,
    };
    let write = |revision, html: &str| GrantOp::Update {
        expected_revision: revision,
        html: html.into(),
    };
    call(&mut pair, 1, publish(0, "one"))?;
    let first = try_owner(&mut pair, grant(1))?;
    assert_eq!(first["revision"], 2);
    assert_eq!(try_owner(&mut pair, grant(1))?, first);
    assert!(
        pair.parent
            .execute(delegated(foreign, &secret, GrantOp::Get))
            .is_err()
    );
    assert!(
        pair.parent
            .execute(delegated(agent, &verifier, GrantOp::Get))
            .is_err()
    );
    let updated = pair
        .parent
        .execute(delegated(agent, &secret, write(2, "two")))?;
    assert_eq!(updated["revision"], 3);
    assert_eq!(
        call(&mut pair, 1, AgentOp::DashboardGet)?["board"]["actions"],
        actions
    );
    assert_eq!(
        pair.parent
            .execute(delegated(agent, &secret, write(2, "two")))?,
        updated
    );
    assert!(
        pair.parent
            .execute(delegated(agent, &secret, write(2, "stale")))
            .is_err()
    );
    let result = pair
        .parent
        .execute(delegated(agent, &secret, GrantOp::Get))?;
    assert_eq!(result["title"], "Metrics");
    assert_eq!(result["html"], "two");
    let checkpoint = snapshot::export(pair.homes[0].path(), &node)?;
    let encoded = serde_json::to_string(&checkpoint)?;
    assert!(!encoded.contains(&secret));
    assert!(encoded.contains(&verifier));
    assert_eq!(serde_json::to_value(&checkpoint)?["version"], 3);
    call(
        &mut pair,
        1,
        AgentOp::DashboardDelete {
            expected_revision: 3,
        },
    )?;
    assert!(
        pair.parent
            .execute(delegated(agent, &secret, GrantOp::Get))
            .is_err()
    );
    {
        let tx = pair.parent.db.transaction()?;
        snapshot::restore(&tx, &checkpoint, &pair.state, &node)?;
        tx.commit()?;
    }
    assert_eq!(
        pair.parent
            .execute(delegated(agent, &secret, GrantOp::Get))?,
        result
    );
    call(&mut pair, 1, publish(3, "three"))?;
    assert_eq!(
        pair.parent
            .execute(delegated(agent, &secret, GrantOp::Get))?["html"],
        "three"
    );
    let revoke = OwnerOp::DashboardGrant {
        agent,
        action: GrantAdmin::Revoke {
            expected_revision: 4,
        },
    };
    assert_eq!(try_owner(&mut pair, revoke.clone())?["revision"], 5);
    assert_eq!(try_owner(&mut pair, revoke)?["revision"], 5);
    assert!(try_owner(&mut pair, grant(1)).is_err());
    assert!(
        pair.parent
            .execute(delegated(agent, &secret, write(5, "revoked")))
            .is_err()
    );
    try_owner(&mut pair, grant(5))?;
    call(
        &mut pair,
        1,
        AgentOp::DashboardDelete {
            expected_revision: 6,
        },
    )?;
    call(&mut pair, 1, publish(7, "new document"))?;
    assert!(
        pair.parent
            .execute(delegated(agent, &secret, GrantOp::Get))
            .is_err()
    );
    try_owner(&mut pair, grant(8))?;
    let paid = pair.homes[0].path().join("test-entitlement");
    let proof = std::fs::read(&paid)?;
    std::fs::remove_file(&paid)?;
    assert!(
        pair.parent
            .execute(delegated(agent, &secret, GrantOp::Get))
            .is_err()
    );
    config::write_private(&paid, &proof)?;
    try_owner(
        &mut pair,
        OwnerOp::Revoke {
            agent_id: agent.to_string(),
        },
    )?;
    assert!(
        pair.parent
            .execute(delegated(agent, &secret, GrantOp::Get))
            .is_err()
    );
    Ok(())
}

#[test]
fn legacy_dashboard_migration_is_atomic_and_replays_after_hosted_restore() -> Result<()> {
    use gent_protocol::dashboard::{GrantAdmin, GrantOp};

    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let agent = uuid::Uuid::parse_str(&pair.agents[1])?;
    let secret = config::secret();
    let verifier = crate::store::grant_verifier(&pair.parent.config.cluster.id, agent, &secret)?;
    let migrate = |expected_revision, html: &str| OwnerOp::DashboardGrant {
        agent,
        action: GrantAdmin::MigrateAndIssue {
            expected_revision,
            verifier: verifier.clone(),
            html: html.into(),
        },
    };
    let get = || Request::DashboardDelegate {
        agent,
        secret: secret.clone(),
        action: GrantOp::Get,
    };
    let html = "<main>測量</main>";
    let define = |revision, widgets| -> Result<AgentOp> {
        Ok(AgentOp::DashboardDefine {
            expected_revision: revision,
            board: serde_json::from_value(json!({"title":"Report","widgets":widgets}))?,
        })
    };
    let buttons: Vec<_> = (0..32)
        .map(|i| json!({"id":format!("b{i}"),"kind":"button","label":format!("Button {i}"),"value":format!("Callback {i}")}))
        .collect();
    call(&mut pair, 1, define(0, &buttons[..])?)?;
    let full = call(&mut pair, 1, AgentOp::DashboardGet)?;
    assert!(try_owner(&mut pair, migrate(1, html)).is_err());
    assert_eq!(call(&mut pair, 1, AgentOp::DashboardGet)?, full);

    call(&mut pair, 1, define(1, &buttons[..2])?)?;
    let legacy = call(&mut pair, 1, AgentOp::DashboardGet)?;
    let before = snapshot::export(pair.homes[0].path(), &node)?;
    assert!(
        pair.parent
            .execute(Request::Owner {
                credential: pair.keys[1].clone(),
                action: migrate(2, html),
            })
            .is_err()
    );
    for rejected in [
        migrate(1, html),
        migrate(2, ""),
        migrate(2, &"x".repeat(65_537)),
    ] {
        assert!(try_owner(&mut pair, rejected).is_err());
    }
    // Fail after writing the new board and publication, immediately before grant insertion.
    pair.parent.db.execute_batch(
        "CREATE TEMP TRIGGER fail_issue BEFORE INSERT ON dashboard_grants
         BEGIN SELECT RAISE(ABORT, 'fixture rejected grant'); END;",
    )?;
    let failed = try_owner(&mut pair, migrate(2, html)).unwrap_err();
    assert!(format!("{failed:#}").contains("fixture rejected grant"));
    pair.parent.db.execute_batch("DROP TRIGGER fail_issue")?;
    let after = snapshot::export(pair.homes[0].path(), &node)?;
    assert_eq!(before.revision, after.revision);
    let before_tables = serde_json::to_value(&before)?["tables"].take();
    let after_tables = serde_json::to_value(&after)?["tables"].take();
    for table in ["dashboards", "dashboard_publications", "dashboard_grants"] {
        assert_eq!(before_tables.get(table), after_tables.get(table));
    }
    assert!(pair.parent.execute(get()).is_err());
    assert_eq!(call(&mut pair, 1, AgentOp::DashboardGet)?, legacy);

    let receipt = try_owner(&mut pair, migrate(2, html))?;
    assert_eq!(receipt["revision"], 3);
    let published = call(&mut pair, 1, AgentOp::DashboardGet)?;
    assert_eq!(published["board"]["title"], "Report");
    let actions: Vec<_> = buttons[..2]
        .iter()
        .map(|b| json!({"id": b["id"], "label": b["label"], "message": b["value"]}))
        .collect();
    assert_eq!(published["board"]["actions"], json!(actions));
    let checkpoint = snapshot::export(pair.homes[0].path(), &node)?;
    let encoded = serde_json::to_string(&checkpoint)?;
    assert!(encoded.contains(&verifier) && !encoded.contains(&secret));
    assert_eq!(serde_json::to_value(&checkpoint)?["version"], 3);
    call(
        &mut pair,
        1,
        AgentOp::DashboardDelete {
            expected_revision: 3,
        },
    )?;
    assert!(pair.parent.execute(get()).is_err());
    let restore = |pair: &mut Pair, saved| -> Result<()> {
        let tx = pair.parent.db.transaction()?;
        snapshot::restore(&tx, saved, &pair.state, &node)?;
        Ok(tx.commit()?)
    };
    let carrier_revision = |pair: &Pair| -> Result<u64> {
        Ok(snapshot::export(pair.homes[0].path(), &node)?.revision)
    };
    let after_delete = carrier_revision(&pair)?;
    assert_eq!(after_delete, checkpoint.revision + 1);
    restore(&mut pair, &checkpoint)?;
    // Restoring the board tables leaves the carrier's checkpoint counter at its post-delete value.
    assert_eq!(carrier_revision(&pair)?, after_delete);
    assert_eq!(try_owner(&mut pair, migrate(2, html))?, receipt);
    assert_eq!(carrier_revision(&pair)?, after_delete);
    assert!(try_owner(&mut pair, migrate(3, html)).is_err());
    assert_eq!(carrier_revision(&pair)?, after_delete);
    assert_eq!(call(&mut pair, 1, AgentOp::DashboardGet)?, published);
    let doc = pair.parent.execute(get())?;
    assert_eq!(doc["agent"], agent.to_string());
    assert_eq!(doc["html"], html);
    assert_eq!(doc["sha256"], receipt["sha256"]);

    restore(&mut pair, &before)?;
    try_owner(
        &mut pair,
        OwnerOp::Revoke {
            agent_id: agent.to_string(),
        },
    )?;
    assert!(try_owner(&mut pair, migrate(2, html)).is_err());
    assert!(pair.parent.execute(get()).is_err());
    Ok(())
}

#[test]
fn chat_profile_survives_web_checkpoint_restore() -> Result<()> {
    let mut pair = fixture();
    let node = pair.child.identity.node.id().to_owned();
    let update = |icon: &str| AgentOp::UpdateProfile {
        name: None,
        expected_generation: None,
        icon: Some(icon.into()),
        color: Some("blue".into()),
    };
    call(&mut pair, 1, update("moon"))?;
    let checkpoint = snapshot::export(pair.homes[0].path(), &node)?;
    call(&mut pair, 1, update("sun"))?;
    let tx = pair.parent.db.transaction()?;
    snapshot::restore(&tx, &checkpoint, &pair.state, &node)?;
    tx.commit()?;
    let identity = call(&mut pair, 1, AgentOp::Identity)?;
    assert_eq!(identity["agent"]["icon"], "moon");
    assert_eq!(identity["agent"]["color"], "blue");
    assert!(
        call(&mut pair, 0, AgentOp::Identity)?["agent"]
            .get("icon")
            .is_none()
    );
    Ok(())
}
