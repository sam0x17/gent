//! Exercise the store RPC boundary and encrypted application/configuration links.
use super::*;

use gent_protocol::configuration_log::Commit;

fn migrate(pair: &mut Pair) -> Result<()> {
    let credential = config::read_private(&pair.homes[0].path().join("owner.key"))?;
    pair.stores[0].prepare_configuration_log(&credential)?;
    let commit = pair.stores[0].configuration_log_migration()?.unwrap();
    for store in &mut pair.stores {
        store.accept_configuration_commit(&commit)?;
    }
    super::directory_push_tests::negotiate(pair);
    Ok(())
}

fn suspend(pair: &mut Pair, node: &str, suspended: bool) -> Result<Commit> {
    let id = Uuid::now_v7().to_string();
    pair.owner(
        0,
        OwnerOp::Configure {
            request_id: id.clone(),
            edit: ConfigurationEdit::SetNodeSuspended {
                node_id: node.into(),
                suspended,
                at_revision: None,
            },
        },
    )?;
    let commit = pair.stores[0].prepare_configuration_proposal(&id)?;
    pair.stores[0].accept_configuration_commit(&commit)?;
    Ok(commit)
}

fn send(target: &str, text: &str) -> AgentOp {
    AgentOp::Send {
        recipient: target.into(),
        request_id: Uuid::now_v7().to_string(),
        text: text.into(),
        files: vec![],
        file_ids: vec![],
    }
}

fn reply(parent: &str) -> AgentOp {
    AgentOp::Reply {
        message_id: parent.into(),
        request_id: Uuid::now_v7().to_string(),
        text: "answer".into(),
        files: vec![],
        file_ids: vec![],
    }
}

#[tokio::test]
async fn suspension_discards_unseen_records_and_stale_exchanges_across_restart() -> Result<()> {
    let mut p = Pair::new().await;
    migrate(&mut p)?;
    let node = p.stores[1].identity.node.id().to_owned();
    let root = p.send(vec![])?["message_id"].as_str().unwrap().to_owned();
    p.pump();
    let pending = p.send(vec![])?["message_id"].as_str().unwrap().to_owned();
    let pause = suspend(&mut p, &node, true)?;
    assert!(p.send(vec![]).is_err());
    // The offline peer has yet to observe suspension. Seal its reply and new
    // registration under the old checkpoint before allowing configuration in.
    let old = p.agent(1, reply(&root))?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let reg = p.stores[1].execute(Request::Agent {
        credential: config::secret(),
        action: AgentOp::Register {
            name: "stale".into(),
            provider: "test".into(),
        },
    })?;
    let group: Vec<u8> =
        p.stores[1]
            .db
            .query_row("SELECT outgoing FROM network_links", [], |r| r.get(0))?;
    while p.stores[1]
        .db
        .prepare("SELECT 1 FROM network_events")?
        .exists([])?
    {
        p.stores[1].data_prepare(&group)?;
    }
    p.stores[1].accept_configuration_commit(&pause)?;
    assert_eq!(p.agent(1, AgentOp::Identity)?["messaging_enabled"], false);
    assert_eq!(p.owner(1, OwnerOp::Status)?["node_suspended"], true);
    let nodes = p.owner(1, OwnerOp::Nodes)?;
    let local = nodes
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == node)
        .unwrap();
    assert_eq!(local["suspended"], true);
    assert_eq!(local["can_configure"], false);
    assert!(p.agent(1, reply(&root)).is_err());
    assert!(p.agent(1, AgentOp::Inbox).is_err());
    assert!(p.stores[1].data_streams()?.is_empty());
    let resume = suspend(&mut p, &node, false)?;
    p.stores[1].accept_configuration_commit(&resume)?;
    p.reopen(0);
    p.reopen(1);
    p.pump();
    assert!(
        !p.stores[0]
            .db
            .prepare("SELECT 1 FROM messages WHERE id=?1")?
            .exists([&old])?
    );
    assert!(
        !p.stores[0]
            .db
            .prepare("SELECT 1 FROM agents WHERE id=?1")?
            .exists([reg["agent"]["id"].as_str().unwrap()])?
    );
    assert!(
        !p.stores[1]
            .db
            .prepare("SELECT 1 FROM messages WHERE id=?1")?
            .exists([&pending])?
    );
    assert!(p.agent(1, reply(&root)).is_err());
    assert_eq!(p.agent(1, AgentOp::WakePending)?["pending"], json!([]));
    let wake_agents = OwnerOp::WakePendingAgents {
        after: None,
        include_submitted_replies: true,
    };
    assert_eq!(p.owner(1, wake_agents.clone())?["agents"], json!([]));
    let fresh = p.send(vec![])?;
    p.pump();
    assert_eq!(p.owner(1, wake_agents)?["agents"], json!([p.agents[1]]));
    let inbox = p.agent(1, AgentOp::Inbox)?;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], fresh["message_id"]);
    p.agent(1, reply(fresh["message_id"].as_str().unwrap()))?;
    p.pump();
    assert_eq!(p.agent(0, AgentOp::Inbox)?.as_array().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn hosted_suspension_blocks_web_and_relay_without_blocking_native_chats() -> Result<()> {
    let mut p = Pair::new().await;
    let (home, child, credential, chat) = super::hosted_tests::host_web_chat(&mut p);
    migrate(&mut p)?;
    let web = |p: &mut Pair, action| {
        p.stores[0].execute(Request::HostedAgent {
            epoch: None,
            node_id: child.id().into(),
            credential: credential.clone(),
            gateway_credential: config::read_private(&home.path().join("owner.key"))?,
            action,
        })
    };
    p.owner(
        0,
        OwnerOp::WebLease {
            node_id: child.id().into(),
            seconds: 25,
        },
    )?;
    let native = p.agents[0].clone();
    let root = p.agent(
        1,
        AgentOp::RequestReply {
            recipient: chat.clone(),
            request_id: Uuid::now_v7().to_string(),
            text: "web request".into(),
            files: vec![],
            file_ids: vec![],
        },
    )?;
    p.pump();
    let turn = root["turn_id"].as_str().unwrap();
    let stale = p.agent(1, send(&chat, "queued for web"))?;
    // Both logical chats use this ordered native link. Seal the hosted record
    // first, including its piggybacked directory, before either peer sees the edit.
    let group: Vec<u8> =
        p.stores[1]
            .db
            .query_row("SELECT outgoing FROM network_links", [], |r| r.get(0))?;
    while p.stores[1]
        .db
        .prepare("SELECT 1 FROM network_events")?
        .exists([])?
    {
        p.stores[1].data_prepare(&group)?;
    }
    let prefix = p.stores[0].data_next(&group)?;
    assert!(p.stores[1].data_outgoing(&group, prefix)?.is_some());
    // A hosted chat can also originate a scoped administration request. Its
    // carrier remains trusted for its own work on the opposite native link.
    let request_id = Uuid::now_v7().to_string();
    let delegated = crate::store::administration::request_id(&chat, &request_id)?;
    let event_id = Uuid::new_v4();
    let edit = ConfigurationEdit::AgentGroups {
        administrator: chat.clone(),
        request_id,
        changes: vec![gent_protocol::administration::GroupChange {
            grant_id: Uuid::new_v4().to_string(),
            group: "operators".into(),
            member: native.clone(),
            action: gent_protocol::administration::GroupAction::Add,
        }],
    };
    let carrier = &p.stores[0];
    let remote = p.stores[1].local_node_id().to_owned();
    let tx = carrier.db.unchecked_transaction()?;
    let session = carrier.network_session(&tx, carrier.identity.state(&tx)?);
    configuration::storage::insert(
        &tx,
        carrier.local_node_id(),
        &delegated.to_string(),
        &remote,
        &configuration::fingerprint(&edit)?,
        &edit,
        None,
    )?;
    let admin_event = Event::ConfigurationRequest {
        request_id: delegated,
        edit: Box::new(edit),
    };
    assert!(session.record_allowed(&remote, &admin_event, session.state.checkpoint().revision)?);
    session.queue(&remote, event_id, admin_event, None)?;
    tx.commit()?;
    let reverse: Vec<u8> = carrier
        .db
        .query_row("SELECT outgoing FROM network_links", [], |r| r.get(0))?;
    let sent_admin = |s: &Store| {
        s.db.prepare_cached("SELECT 1 FROM network_sent WHERE id=?1")?
            .exists([event_id.to_string()])
    };
    for _ in 0..100 {
        if sent_admin(&p.stores[0])? {
            break;
        }
        p.stores[0].data_prepare(&reverse)?;
    }
    assert!(sent_admin(&p.stores[0])?);
    let pause = suspend(&mut p, child.id(), true)?;
    p.stores[1].accept_configuration_commit(&pause)?;
    assert_eq!(web(&mut p, AgentOp::Identity)?["messaging_enabled"], false);
    assert!(web(&mut p, reply(turn)).is_err());
    assert!(p.agent(0, send(&chat, "local attempt")).is_err());
    assert!(p.agent(1, send(&chat, "remote attempt")).is_err());
    let working = p.agent(1, send(&native, "carrier still active"))?;
    p.pump();
    assert!(
        !p.stores[1]
            .db
            .prepare("SELECT 1 FROM configuration_edits WHERE id=?1")?
            .exists([delegated.to_string()])?
    );
    assert!(p.stores[0].data_next(&group)? > prefix + 1);
    assert!(
        !p.stores[0]
            .db
            .prepare("SELECT 1 FROM network_partial WHERE group_id=?1")?
            .exists([&group])?
    );
    assert!(
        !p.stores[0]
            .db
            .prepare("SELECT 1 FROM messages WHERE id=?1")?
            .exists([stale["message_id"].as_str().unwrap()])?
    );
    assert_eq!(p.agent(0, AgentOp::Inbox)?[0]["id"], working["message_id"]);
    assert_eq!(
        p.agent(
            1,
            AgentOp::RelayTurnStatus {
                turn_id: turn.into(),
                after_message_id: None
            }
        )?["state"],
        "blocked"
    );
    let resume = suspend(&mut p, child.id(), false)?;
    p.stores[1].accept_configuration_commit(&resume)?;
    assert!(web(&mut p, AgentOp::RelayNext)?.is_null());
    assert!(web(&mut p, reply(turn)).is_err());
    let fresh = p.agent(1, send(&chat, "new web message"))?;
    p.pump();
    assert_eq!(web(&mut p, AgentOp::Inbox)?[0]["id"], fresh["message_id"]);
    Ok(())
}

#[tokio::test]
async fn interrupted_direct_mesh_resumes_without_importing_an_old_welcome() -> Result<()> {
    let mut p = Pair::new().await;
    migrate(&mut p)?;
    // Model two enrolled peers establishing their first direct data links.
    for s in &mut p.stores {
        s.db.execute("DELETE FROM network_links", [])?;
        s.mesh_tick()?;
    }
    fn deliver(p: &mut Pair, from: usize) -> Result<()> {
        let peer = p.stores[from].local_node_id().to_owned();
        for packet in p.stores[from].direct_mesh_outgoing()? {
            let receipt = p.stores[1 - from].receive_direct_mesh(&peer, &packet)?;
            p.stores[from].direct_mesh_finished(&receipt)?;
            p.stores[1 - from].direct_mesh_receipt_published(packet.group())?;
        }
        Ok(())
    }
    deliver(&mut p, 0)?;
    deliver(&mut p, 1)?;
    for s in &mut p.stores {
        s.mesh_tick()?;
    }
    let left = p.stores[0].local_node_id().to_owned();
    let right = p.stores[1].local_node_id().to_owned();
    let old = p.stores[0]
        .direct_mesh_outgoing()?
        .pop()
        .context("missing Welcome")?;
    deliver(&mut p, 1)?;
    p.stores[0].mesh_tick()?;
    assert!(
        p.stores[0]
            .db
            .prepare("SELECT 1 FROM network_links")?
            .exists([])?
    );
    assert!(
        !p.stores[1]
            .db
            .prepare("SELECT 1 FROM network_links")?
            .exists([])?
    );
    let pause = suspend(&mut p, &right, true)?;
    p.stores[1].accept_configuration_commit(&pause)?;
    assert!(p.stores[1].receive_direct_mesh(&left, &old).is_err());
    let resume = suspend(&mut p, &right, false)?;
    p.stores[1].accept_configuration_commit(&resume)?;
    p.reopen(0);
    p.reopen(1);
    assert!(p.stores[1].receive_direct_mesh(&left, &old).is_err());
    assert!(p.stores[1].direct_mesh_receipt(old.group())?.is_none());
    for _ in 0..4 {
        for s in &mut p.stores {
            s.mesh_tick()?;
        }
        for from in 0..2 {
            let incoming = p.stores[1 - from].direct_mesh_incoming()?;
            let current = p.stores[from].direct_mesh_outgoing()?;
            for packet in current {
                assert!(incoming.iter().any(|(_, g)| g == packet.group()));
            }
            deliver(&mut p, from)?;
        }
    }
    p.send(vec![])?;
    p.pump();
    assert_eq!(p.agent(1, AgentOp::Inbox)?.as_array().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn scheduler_checks_current_authority_and_consumes_missed_occurrences() -> Result<()> {
    use gent_protocol::wake_schedule::{Action, Schedule};
    use std::sync::Mutex;
    let mut p = Pair::new().await;
    migrate(&mut p)?;
    let node = p.stores[1].local_node_id().to_owned();
    let schedule = |name: &str| AgentOp::WakeSchedule {
        name: name.into(),
        prompt: "run once".into(),
        schedule: Schedule::Interval { seconds: 3600 },
        action: Action::NewChat {
            context: String::new(),
        },
    };
    // Use a provider capable of launching a new chat on this native member.
    let key = config::secret();
    let reg = |action| Request::Agent {
        credential: key.clone(),
        action,
    };
    p.stores[1].execute(reg(AgentOp::Register {
        name: "scheduled".into(),
        provider: "codex".into(),
    }))?;
    p.stores[1].execute(reg(schedule("stale")))?;
    p.stores[1]
        .db
        .execute("UPDATE wake_jobs SET next_run_at=?1", [now() - 1])?;
    let pause = suspend(&mut p, &node, true)?;
    let resume = suspend(&mut p, &node, false)?;
    let [_, mut s] = p.stores;
    let (relay, requests) = crate::sync::test_http::service(vec![
        (409, vec![], ""),
        (204, vec![], "X-Gent-Suspension: 1\r\n"),
    ])
    .await;
    s.transport_relay = Some(relay);
    let s = Arc::new(Mutex::new(s));
    assert!(
        super::super::super::wake_jobs::poll(s.clone())
            .await
            .unwrap_err()
            .to_string()
            .contains("409")
    );
    {
        let mut s = s.lock().unwrap();
        assert!(!s.db.prepare("SELECT 1 FROM wake_job_runs")?.exists([])?);
        s.accept_configuration_commit(&pause)?;
        // A due interval and an older unclaimed child survive an offline gap.
        let at = now() - 1;
        s.db.execute("UPDATE wake_jobs SET next_run_at=?1", [at])?;
        s.db.execute(
            "INSERT INTO wake_job_runs(agent,name,id,scheduled_at,state)
            SELECT agent,name,'old',?1,'pending' FROM wake_jobs",
            [at],
        )?;
        s.accept_configuration_commit(&resume)?;
        assert!(!s.db.prepare("SELECT 1 FROM wake_job_runs")?.exists([])?);
        assert!(
            !s.db
                .prepare("SELECT 1 FROM wake_jobs WHERE next_run_at<=?1")?
                .exists([now()])?
        );
        s.execute(reg(schedule("fresh")))?;
        s.db.execute(
            "UPDATE wake_jobs SET next_run_at=?1 WHERE name='fresh'",
            [at],
        )?;
    }
    super::super::super::wake_jobs::poll(s.clone()).await?;
    assert!(
        s.lock()
            .unwrap()
            .db
            .prepare("SELECT 1 FROM wake_job_runs WHERE name='fresh' AND state='pending'")?
            .exists([])?
    );
    assert_eq!(requests.await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn hosted_takeover_can_leave_a_suspended_carrier_without_reviving_queued_data() -> Result<()>
{
    let mut p = Pair::new().await;
    let (home, child, credential, chat) = super::hosted_tests::host_web_chat(&mut p);
    migrate(&mut p)?;
    let here = p.stores[0].local_node_id().to_owned();
    let other = p.stores[1].local_node_id().to_owned();
    let move_to = |p: &mut Pair, parent: &str| -> Result<()> {
        let id = Uuid::now_v7().to_string();
        p.owner(
            0,
            OwnerOp::Configure {
                request_id: id.clone(),
                edit: ConfigurationEdit::HostNode {
                    node_id: child.id().into(),
                    parent: parent.into(),
                },
            },
        )?;
        let commit = p.stores[0].prepare_configuration_proposal(&id)?;
        for s in &mut p.stores {
            s.accept_configuration_commit(&commit)?;
        }
        Ok(())
    };
    p.owner(
        0,
        OwnerOp::WebLease {
            node_id: child.id().into(),
            seconds: 25,
        },
    )?;
    let snapshot = crate::store::hosted::snapshot::export(p.homes[0].path(), child.id())?;
    let checkpoint = home.path().join("checkpoint.json");
    config::write_private(&checkpoint, &serde_json::to_vec(&snapshot)?)?;
    move_to(&mut p, &other)?;
    let stale = p.agent(0, send(&chat, "pending on previous route"))?;
    let pause = suspend(&mut p, &other, true)?;
    p.stores[1].accept_configuration_commit(&pause)?;
    assert!(p.agent(0, send(&chat, "old carrier suspended")).is_err());
    p.owner(
        0,
        OwnerOp::WebAdmission {
            node_id: child.id().into(),
            body_hash: [1; 32],
        },
    )?;
    p.owner(
        0,
        OwnerOp::WebGrant {
            node_id: child.id().into(),
            epoch: 1,
            expires_at: (now() + 20) as u64,
        },
    )?;
    let restore = OwnerOp::RestoreWebNode {
        node_id: child.id().into(),
        epoch: Some(1),
        home: home.path().into(),
        checkpoint,
    };
    assert!(p.owner(0, restore.clone()).is_err());
    assert!(
        crate::store::hosted::snapshot::export_for_epoch(p.homes[0].path(), child.id(), 1).is_err()
    );
    move_to(&mut p, &here)?;
    p.owner(0, restore)?;
    p.stores[0].reconcile_hosted_routes()?;
    let fresh = p.agent(0, send(&chat, "current carrier"))?;
    let inbox = p.stores[0].execute(Request::HostedAgent {
        node_id: child.id().into(),
        epoch: Some(1),
        credential,
        gateway_credential: config::read_private(&home.path().join("owner.key"))?,
        action: AgentOp::Inbox,
    })?;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], fresh["message_id"]);
    assert_ne!(inbox[0]["id"], stale["message_id"]);
    Ok(())
}

#[tokio::test]
async fn offline_target_migrates_and_recovers_through_authenticated_configuration_reads()
-> Result<()> {
    use crate::{
        configuration_log::ConfigurationRelay,
        sync::{admission::local_data, test_http},
    };

    let mut pair = Pair::new().await;
    let node = pair.stores[1].local_node_id().to_owned();
    // Exercise the recovery path of an ordinary reader with no write capability.
    pair.owner(
        0,
        OwnerOp::DelegateConfiguration {
            node_id: node.clone(),
            allow: false,
        },
    )?;
    pair.pump();
    let owner = config::read_private(&pair.homes[0].path().join("owner.key"))?;
    let bootstrap = pair.stores[0].prepare_configuration_log(&owner)?;
    let migration = pair.stores[0].configuration_log_migration()?.unwrap();
    let migrated = pair.stores[0].accept_configuration_commit(&migration)?.head;
    let pause = suspend(&mut pair, &node, true)?;
    let suspended = pair.stores[0].configuration_log_head()?.unwrap();
    let resume = suspend(&mut pair, &node, false)?;
    let resumed = pair.stores[0].configuration_log_head()?.unwrap();
    let status = |sequence, suspended: bool| {
        serde_json::to_vec(
            &json!({"node_id": node, "generation": sequence, "sequence": sequence,
                "suspended": suspended, "data_allowed": !suspended}),
        )
    };
    let mark = "X-Gent-Suspension: 1\r\n";
    let (relay, requests) = test_http::service(vec![
        (200, serde_json::to_vec(&bootstrap)?, ""),
        (200, serde_json::to_vec(&migration)?, ""),
        (409, vec![], ""),
        (200, serde_json::to_vec(&suspended)?, ""),
        (200, serde_json::to_vec(&pause)?, ""),
        (200, status(suspended.sequence, true)?, ""),
        (200, serde_json::to_vec(&suspended)?, ""),
        (200, serde_json::to_vec(&pause)?, ""),
        (200, status(suspended.sequence, true)?, mark),
        (200, serde_json::to_vec(&resumed)?, ""),
        (200, serde_json::to_vec(&resume)?, ""),
        (200, status(resumed.sequence, false)?, mark),
        (204, vec![], mark),
    ])
    .await;
    let [_, mut target] = pair.stores;
    target.transport_relay = Some(relay.clone());
    let target = Arc::new(std::sync::Mutex::new(target));
    let config = ConfigurationRelay::from_relay(relay);
    let current = || target.lock().unwrap().configuration_log_head();

    assert!(config.sync_once(target.clone()).await?);
    assert_eq!(current()?, Some(migrated.clone()));
    assert!(local_data(target.clone(), vec![]).await.is_err());
    assert!(config.sync_once(target.clone()).await.is_err());
    assert_eq!(current()?, Some(migrated.clone()));
    assert!(config.sync_once(target.clone()).await?);
    assert_eq!(current()?, Some(suspended.clone()));
    assert!(target.lock().unwrap().sync_streams()?.is_empty());
    assert!(local_data(target.clone(), vec![]).await.is_err());
    assert!(config.sync_once(target.clone()).await?);
    assert_eq!(current()?, Some(resumed.clone()));
    local_data(target, vec![]).await?;

    let expected = [
        "bootstrap".into(),
        format!("records/{}", migrated.sequence),
        "admission/self".into(),
        "head".into(),
        format!("records/{}", suspended.sequence),
        "status".into(),
        "head".into(),
        format!("records/{}", suspended.sequence),
        "status".into(),
        "head".into(),
        format!("records/{}", resumed.sequence),
        "status".into(),
        "admission/self".into(),
    ];
    let calls = requests.await?;
    assert_eq!(calls.len(), expected.len());
    for ((request, body), route) in calls.iter().zip(expected) {
        assert!(request.starts_with(&format!("GET /v1/configuration/{route} HTTP/1.1\r\n")));
        assert!(body.is_empty());
    }
    Ok(())
}
