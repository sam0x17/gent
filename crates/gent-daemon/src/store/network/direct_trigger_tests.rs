//! Exercise the restricted trigger protocol through ordinary local owner RPC.
use super::*;
use crate::sync::direct::wake_triggers::{Call, Pin};
use gent_protocol::wake_schedule::{Action, MAX_CONTEXT_BYTES, Schedule};
use iroh::EndpointId;

fn owner(credential: &str, action: OwnerOp) -> Request {
    Request::Owner {
        credential: credential.into(),
        action,
    }
}

fn list(node: Option<&str>, after: Option<&str>) -> OwnerOp {
    OwnerOp::WakeTriggers {
        node: node.map(str::to_owned),
        after: after.map(str::to_owned),
    }
}

#[tokio::test]
async fn trigger_management_lists_and_edits_at_the_host_over_quic() -> Result<()> {
    let mut pair = Pair::new().await;
    let host = pair.stores[1].local_node_id().to_owned();
    let agent = pair.stores[1].execute(Request::Agent {
        credential: config::secret(),
        action: AgentOp::Register {
            name: "trigger-chat".into(),
            provider: "codex".into(),
        },
    })?["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    pair.owner(
        0,
        OwnerOp::DelegateConfiguration {
            node_id: host.clone(),
            allow: false,
        },
    )?;
    pair.pump();
    super::super::directory_push_tests::negotiate(&mut pair);
    let keys = pair
        .homes
        .each_ref()
        .map(|h| config::read_private(&h.path().join("owner.key")).unwrap());
    let stores = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let call = |i: usize, req| socket_call(pair.homes[i].path(), stores[i].clone(), req);

    assert!(call(0, owner("wrong", list(None, None))).await.is_err());
    assert_eq!(
        call(1, owner(&keys[1], list(None, None))).await?["jobs"],
        json!([])
    );
    let offline = call(0, owner(&keys[0], list(Some(&host), None)))
        .await
        .unwrap_err();
    assert!(offline.to_string().contains("offline"), "{offline}");
    let _direct = connect(&stores).await?;

    // Each row is over 120 KiB on the wire after control-character escaping.
    let prompt = "p\u{1f}".to_owned() + &"\u{1f}".repeat(4094);
    let action = Action::NewChat {
        context: "\u{1f}".repeat(MAX_CONTEXT_BYTES),
    };
    let set = |name: &str| OwnerOp::SetWakeTrigger {
        agent: agent.clone(),
        name: name.into(),
        prompt: prompt.clone(),
        schedule: Schedule::Interval { seconds: 7200 },
        action: action.clone(),
    };
    let remove = |name: &str| OwnerOp::RemoveWakeTrigger {
        agent: agent.clone(),
        name: name.into(),
    };
    for name in ["first", "second"] {
        assert_eq!(call(0, owner(&keys[0], set(name))).await?["prompt"], prompt);
    }
    let read = |after: Option<&str>| owner(&keys[0], list(Some(&host), after));
    let page = call(0, read(None)).await?;
    assert_eq!(page["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(page["jobs"][0]["name"], "first");
    assert_eq!(page["jobs"][0]["agent"], agent);
    assert_eq!(page["jobs"][0]["action"], serde_json::to_value(&action)?);
    let next = page["next"].as_str().unwrap();
    assert_eq!(
        call(0, read(Some(next))).await?["jobs"][0]["name"],
        "second"
    );
    assert_eq!(
        call(1, owner(&keys[1], list(Some(&host), None))).await?,
        page
    );
    assert_eq!(
        call(0, owner(&keys[0], list(None, None))).await?["jobs"],
        json!([])
    );
    assert_eq!(
        call(0, owner(&keys[0], remove("first"))).await?["removed"],
        true
    );
    assert_eq!(
        call(0, owner(&keys[0], remove("first"))).await?["removed"],
        false
    );
    assert_eq!(call(0, read(None)).await?["jobs"][0]["name"], "second");
    Ok(())
}

#[tokio::test]
async fn trigger_host_denies_non_admin_unknown_and_stale_requesters() -> Result<()> {
    let mut pair = Pair::new().await;
    let nodes = pair.stores.each_ref().map(|s| s.local_node_id().to_owned());
    let credentials = pair
        .homes
        .each_ref()
        .map(|h| config::read_private(&h.path().join("owner.key")).unwrap());
    pair.owner(
        0,
        OwnerOp::DelegateConfiguration {
            node_id: nodes[1].clone(),
            allow: true,
        },
    )?;
    pair.pump();
    let ids = super::super::chat_rename_tests::endpoints(&mut pair)?;
    let chat = Uuid::parse_str(&pair.agents[0])?;
    let target = |p: &Pair| -> Result<Pin> {
        Ok(p.stores[1]
            .trigger_target(&credentials[1], None, Some(chat))?
            .unwrap()
            .0)
    };
    let pin = target(&pair)?;
    pair.stores[0].check_trigger_peer(ids[1], &pin)?;
    assert!(
        pair.stores[0]
            .check_trigger_peer(iroh::SecretKey::generate().public(), &pin)
            .is_err()
    );
    let mut wrong_identity = pin.clone();
    wrong_identity.requester.clone_from(&nodes[0]);
    assert!(
        pair.stores[0]
            .check_trigger_peer(ids[1], &wrong_identity)
            .is_err()
    );
    let set = || Call::Set {
        name: "job".into(),
        prompt: "Check status".into(),
        schedule: Schedule::default(),
        action: Action::WakeChat,
    };
    // A real local registration update lands between admission and execution.
    pair.owner(
        0,
        OwnerOp::RenameAgent {
            agent_id: chat.to_string(),
            name: "Renamed".into(),
            expected_generation: pin.chat.unwrap().1,
        },
    )?;
    assert!(pair.stores[0].serve_trigger(ids[1], &pin, set()).is_err());
    pair.pump();
    let current = target(&pair)?;
    pair.stores[0].check_trigger_peer(ids[1], &current)?;
    pair.stores[0].serve_trigger(ids[1], &current, set())?;

    // The authenticated endpoint stays live, but its native admin grant ends.
    pair.owner(
        0,
        OwnerOp::DelegateConfiguration {
            node_id: nodes[1].clone(),
            allow: false,
        },
    )?;
    let remove = || Call::Remove { name: "job".into() };
    assert!(
        pair.stores[0]
            .serve_trigger(ids[1], &current, remove())
            .is_err()
    );
    pair.pump();
    // Even the new public checkpoint and a real current endpoint cannot grant authority.
    let mut current = current;
    current.checkpoint = pair.stores[0]
        .identity
        .state(&pair.stores[0].db)?
        .checkpoint()
        .state_hash;
    assert!(pair.stores[0].check_trigger_peer(ids[1], &current).is_err());
    assert!(
        pair.stores[0]
            .serve_trigger(ids[1], &current, remove())
            .is_err()
    );
    assert!(
        pair.stores[1]
            .trigger_target(&credentials[1], None, Some(chat))
            .is_err()
    );
    assert_eq!(pair.owner(0, list(None, None))?["jobs"][0]["name"], "job");

    // Even an administrator cannot use a cached endpoint after identity rotation.
    let (pin, _) = pair.stores[0]
        .trigger_target(&credentials[0], Some(&nodes[1]), None)?
        .unwrap();
    pair.stores[1].check_trigger_peer(ids[0], &pin)?;
    let replacement: EndpointId = iroh::SecretKey::generate().public();
    pair.stores[0].advertise_direct(
        iroh::EndpointAddr::new(replacement).with_ip_addr("127.0.0.1:32314".parse()?),
    )?;
    pair.pump();
    assert!(
        pair.stores[1]
            .serve_trigger(ids[0], &pin, Call::List { after: None })
            .is_err()
    );
    pair.stores[1].check_trigger_peer(replacement, &pin)?;
    Ok(())
}

#[test]
fn trigger_wire_excludes_worker_operations_and_credentials() {
    for message in [
        json!({"op":"wake_spawn_pending"}),
        json!({"op":"wake_spawn_claim","id":Uuid::new_v4()}),
        json!({"op":"wake_spawn_result","id":Uuid::new_v4()}),
        json!({"op":"list","credential":"fixture"}),
        json!({"op":"remove","name":"job","agent":Uuid::new_v4()}),
    ] {
        assert!(serde_json::from_value::<Call>(message).is_err());
    }
}
