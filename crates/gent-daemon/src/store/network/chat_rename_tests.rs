use super::*;
use crate::store::chat_rename::{Command, Decision, Delivery};
use iroh::{EndpointAddr, EndpointId, SecretKey};

fn op(id: &str, name: &str, generation: u64) -> OwnerOp {
    OwnerOp::RenameAgent {
        agent_id: id.into(),
        name: name.into(),
        expected_generation: generation,
    }
}
fn row(p: &mut Pair, i: usize, id: &str) -> Result<Value> {
    Ok(p.owner(i, OwnerOp::Agents)?
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap()
        .clone())
}
pub(super) fn endpoints(p: &mut Pair) -> Result<[EndpointId; 2]> {
    super::directory_push_tests::negotiate(p);
    let ids = std::array::from_fn(|_| SecretKey::generate().public());
    for (store, id) in p.stores.iter_mut().zip(ids) {
        store.advertise_direct(EndpointAddr::new(id).with_ip_addr("127.0.0.1:32313".parse()?))?;
    }
    p.pump();
    Ok(ids)
}
fn work(p: &Pair, i: usize) -> Result<Delivery> {
    p.stores[i]
        .db
        .execute("UPDATE chat_rename_requests SET due=0", [])?;
    p.stores[i]
        .next_rename()?
        .context("expected a pending management request")
}
pub(super) fn dispatch(p: &Pair, i: usize) -> Result<Command> {
    let delivery = work(p, i)?;
    p.stores[i].dispatch_rename(delivery.address.id, &delivery.command)?;
    Ok(delivery.command)
}

#[tokio::test]
async fn native_rename_replays_the_original_decision_after_a_lost_reply_and_later_generation()
-> Result<()> {
    let mut p = Pair::new().await;
    let ids = endpoints(&mut p)?;
    let chat = p.agents[1].clone();
    let action = op(&chat, "Build", 1);
    let queue = p.owner(0, action.clone())?;
    assert_eq!(queue["state"], "queued");
    p.reopen(0);
    assert_eq!(p.owner(0, action.clone())?, queue);
    let command = dispatch(&p, 0)?;
    assert!(
        p.stores[1]
            .serve_rename(SecretKey::generate().public(), &command)
            .is_err()
    );
    assert_eq!(
        p.stores[1].serve_rename(ids[0], &command)?,
        Decision::Applied
    );
    assert_eq!(
        p.owner(1, op(&chat, "Later", 2))?["registration_generation"],
        3
    );
    p.pump();
    p.reopen(1);
    let replay = dispatch(&p, 0)?;
    assert_eq!(command.id, replay.id);
    let mut fork = serde_json::to_value(&replay)?;
    fork["name"] = json!("Another name under the same request ID");
    assert!(
        p.stores[1]
            .serve_rename(ids[0], &serde_json::from_value(fork)?)
            .is_err()
    );
    let decision = p.stores[1].serve_rename(ids[0], &replay)?;
    assert_eq!(decision, Decision::Applied);
    p.stores[0].finish_rename(ids[1], &replay, decision)?;
    assert!(p.owner(0, action).is_err());
    let current = row(&mut p, 0, &chat)?;
    assert_eq!(current["rename_request"]["state"], "applied");
    assert_eq!(current["name"], "Later");
    assert_eq!(current["registration_generation"], 3);
    p.owner(0, op(&chat, "Stale proposal", 3))?;
    let stale = dispatch(&p, 0)?;
    p.owner(1, op(&chat, "Fourth", 3))?;
    assert_eq!(p.stores[1].serve_rename(ids[0], &stale)?, Decision::Changed);
    assert_eq!(row(&mut p, 1, &chat)?["name"], "Fourth");
    Ok(())
}

#[tokio::test]
async fn revoked_admin_cannot_edit_and_a_new_intent_can_retry_the_same_name() -> Result<()> {
    let mut p = Pair::new().await;
    let ids = endpoints(&mut p)?;
    let chat = p.agents[0].clone();
    let caller = p.stores[1].identity.node.id().to_owned();
    let action = op(&chat, "Build", 1);
    let first = p.owner(1, action.clone())?;
    let c = dispatch(&p, 1)?;
    p.owner(
        0,
        OwnerOp::DelegateConfiguration {
            node_id: caller.clone(),
            allow: false,
        },
    )?;
    let denied = p.stores[0].serve_rename(ids[1], &c)?;
    assert_eq!(denied, Decision::Denied);
    p.stores[1].finish_rename(ids[0], &c, denied)?;
    p.pump();
    assert_ne!(row(&mut p, 1, &chat)?["can_rename"], true);
    assert!(p.owner(1, action.clone()).is_err());
    p.owner(
        0,
        OwnerOp::DelegateConfiguration {
            node_id: caller,
            allow: true,
        },
    )?;
    p.pump();
    let second = p.owner(1, action)?;
    assert_ne!(first["request_id"], second["request_id"]);
    let again = dispatch(&p, 1)?;
    assert_eq!(p.stores[0].serve_rename(ids[1], &again)?, Decision::Applied);
    assert_eq!(p.stores[0].serve_rename(ids[1], &c)?, Decision::Denied);
    Ok(())
}

#[tokio::test]
async fn downgrade_before_and_after_dispatch_never_enqueues_a_rename_on_the_message_stream()
-> Result<()> {
    let mut p = Pair::new().await;
    let chat = p.agents[1].clone();
    let action = op(&chat, "Identical", 1);
    assert!(p.owner(0, action.clone()).is_err());
    let ids = endpoints(&mut p)?;
    let host = p.stores[1].local_node_id().to_owned();
    let proof = |p: &mut Pair, v: u8| -> Result<()> {
        let store = &mut p.stores[0];
        store
            .db
            .execute("UPDATE node_presence SET next_probe_at=0", [])?;
        store.presence_tick()?;
        let raw: String = store.db.query_row(
            "SELECT challenge FROM node_presence WHERE peer=?1",
            [&host],
            |r| r.get(0),
        )?;
        let tx = store.db.unchecked_transaction()?;
        store
            .network_session(&tx, store.identity.state(&tx)?)
            .presence_receive(
                &host,
                wire::acknowledgement(Uuid::parse_str(&raw)?, v),
                true,
            )?;
        tx.commit()?;
        Ok(())
    };
    let first = p.owner(0, action.clone())?;
    proof(&mut p, messages::wire::PUBLICATION_VERSION)?;
    assert_eq!(
        row(&mut p, 0, &chat)?["rename_request"]["state"],
        "rejected"
    );
    assert!(p.owner(0, action.clone()).is_err());
    proof(&mut p, messages::wire::CHAT_RENAME_VERSION)?;
    assert_ne!(p.owner(0, action)?["request_id"], first["request_id"]);
    let command = dispatch(&p, 0)?;
    let d = p.stores[1].serve_rename(ids[0], &command)?;
    proof(&mut p, messages::wire::PUBLICATION_VERSION)?;
    assert_eq!(
        row(&mut p, 0, &chat)?["rename_request"]["state"],
        "unconfirmed"
    );
    for s in &p.stores {
        let incompatible:bool=s.db.query_row("SELECT EXISTS(SELECT 1 FROM network_events WHERE json_extract(CAST(body AS TEXT),'$.version')>12)",[],|r|r.get(0))?;
        assert!(!incompatible);
    }
    let id = p.send(vec![])?["message_id"].clone();
    p.pump();
    assert_eq!(p.agent(1, AgentOp::Inbox)?[0]["id"], id);
    p.stores[0].finish_rename(ids[1], &command, d)?;
    assert_eq!(row(&mut p, 0, &chat)?["rename_request"]["state"], "applied");
    Ok(())
}

#[tokio::test]
async fn real_management_connection_returns_only_the_pinned_carriers_decision() -> Result<()> {
    use crate::sync::direct::Direct;
    let mut p = Pair::new().await;
    super::directory_push_tests::negotiate(&mut p);
    let target = p.agents[1].clone();
    let creds = config::read_private(&p.homes[0].path().join("owner.key"))?;
    let action = op(&target, "Independent call", 1);
    p.owner(0, action.clone())?;
    let stores = p.stores.map(|s| Arc::new(std::sync::Mutex::new(s)));
    let health = stores
        .each_ref()
        .map(|s| s.lock().unwrap().sync_health.clone());
    let caller = Direct::start(stores[0].clone(), health[0].clone())
        .await?
        .unwrap();
    let host = Direct::start(stores[1].clone(), health[1].clone())
        .await?
        .unwrap();
    caller.advertise(stores[0].clone()).await?;
    host.advertise(stores[1].clone()).await?;
    super::direct_tests::pump(&stores);
    let work = stores[0].lock().unwrap().next_rename()?.unwrap();
    caller.send_rename(stores[0].clone(), work).await?;
    super::direct_tests::pump(&stores);
    let value = stores[0].lock().unwrap().execute(Request::Owner {
        credential: creds,
        action,
    })?;
    assert_eq!(value["state"], "applied");
    assert_eq!(value["name"], "Independent call");
    assert_eq!(value["registration_generation"], 2);
    Ok(())
}

#[tokio::test]
async fn full_offline_queue_releases_capacity_and_history_has_a_hard_bound() -> Result<()> {
    let mut p = Pair::new().await;
    super::directory_push_tests::negotiate(&mut p);
    let chat = p.agents[1].clone();
    let s = &p.stores[0];
    // Both abandoned and possibly delivered intents survive reconnect/restart.
    s.db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<128)
        INSERT INTO chat_rename_requests(id,agent,host,name,generation,command,state,sent,expires)
        SELECT 'missing-'||i, 'removed-chat', 'removed-host', 'old',1,X'00','queued',i%2,unixepoch()+86400 FROM n;
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1100)
        INSERT INTO chat_rename_requests(id,agent,host,name,generation,command,state,expires)
        SELECT 'old-'||i,'old','old','old',1,X'00','rejected',0 FROM n;")?;
    assert_eq!(p.owner(0, op(&chat, "Healthy", 1))?["state"], "queued");
    let db = &p.stores[0].db;
    let (pending,finished):(usize,usize)=db.query_row("SELECT COUNT(*) FILTER (WHERE state='queued'),COUNT(*) FILTER(WHERE state<>'queued') FROM chat_rename_requests",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
    assert_eq!(pending, 1);
    assert!(finished <= 1024);
    Ok(())
}
