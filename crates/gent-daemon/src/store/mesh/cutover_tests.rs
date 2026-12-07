use super::*;

fn installed(store: &Store) -> Result<(Vec<u8>, Vec<u8>)> {
    Ok(store
        .db
        .query_row("SELECT outgoing,incoming FROM network_links", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?)
}

fn exchange(pair: &Pair) -> Result<()> {
    for (sender, receiver) in [(0, 1), (1, 0)] {
        let from = &pair.stores[sender];
        let to = &pair.stores[receiver];
        for packet in from.direct_mesh_outgoing()? {
            let receipt = to.receive_direct_mesh(from.local_node_id(), &packet)?;
            from.direct_mesh_finished(&receipt)?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn late_selection_crash_and_atomic_cutover_keep_post_fence_chat() -> Result<()> {
    let mut pair = Pair::new().await;
    let owner = &pair.stores[0];
    let mut policy = owner.identity.state(&owner.db)?.state().policy.clone();
    for (actor, peer, permission) in [(1, 0, Permission::Send), (0, 1, Permission::Receive)] {
        policy.rules.push(Rule {
            actor: Selector::Agent(pair.agents[actor].clone()),
            peer: Selector::Agent(pair.agents[peer].clone()),
            permission,
            effect: Effect::Allow,
        });
    }
    pair.stores[0].execute(Request::Owner {
        credential: config::read_private(&pair.homes[0].path().join("owner.key"))?,
        action: OwnerOp::SetPolicy { policy },
    })?;
    pair.pump();
    let ids = pair.stores.each_ref().map(|s| s.local_node_id().to_owned());
    let old = installed(&pair.stores[0])?;
    let historical = pair.stores[0].data_outgoing(&old.0, 0)?.unwrap();
    let uncertain = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let snap = pair.homes[0].path().join("before-send.sqlite");
    std::fs::copy(pair.homes[0].path().join("state.sqlite3"), &snap)?;
    pair.pump();
    let ahead = pair.stores[1].transport_receipt(&old.0, false)?;
    drop(pair.stores);
    std::fs::copy(snap, pair.homes[0].path().join("state.sqlite3"))?;
    pair.stores = pair
        .homes
        .each_ref()
        .map(|home| Store::open(home.path()).unwrap());
    assert!(
        pair.stores[0]
            .transport_confirm(&old.0, false, Some(&ahead))
            .is_err()
    );
    assert!(pair.stores[0].data_link_rollback(&ids[1])?.is_some());
    let fresh = pair.send(vec![])?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let queued = |s: &Store, id: &str| -> Result<bool> {
        Ok(s.db
            .prepare_cached("SELECT 1 FROM network_events WHERE subject=?1 AND offset=0")?
            .exists([id])?)
    };
    assert!(!queued(&pair.stores[0], &uncertain)?);
    assert!(queued(&pair.stores[0], &fresh)?);

    let (_, hello) = pair.stores[0].next_repair_request()?.unwrap();
    let challenge = pair.stores[1].accept_repair_request(&ids[0], &hello)?;
    pair.stores[0].confirm_repair_request(&ids[1], &hello, &challenge)?;
    let (_, echo) = pair.stores[0].next_repair_request()?.unwrap();
    let selected = pair.stores[1].accept_repair_request(&ids[0], &echo)?;
    assert!(pair.stores[1].data_next(&old.0).is_err());
    let from_responder = pair.agent(
        1,
        AgentOp::Send {
            recipient: pair.agents[0].clone(),
            request_id: Uuid::now_v7().to_string(),
            text: "new work on responder".into(),
            files: vec![],
            file_ids: vec![],
        },
    )?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(queued(&pair.stores[1], &from_responder)?);
    pair.stores[1].mesh_tick()?;
    let offer = pair.stores[1].direct_mesh_outgoing()?.pop().unwrap();
    assert!(pair.stores[0].receive_direct_mesh(&ids[1], &offer).is_err());
    for i in 0..2 {
        pair.reopen(i);
    }
    pair.stores[0].confirm_repair_request(&ids[1], &echo, &selected)?;
    assert!(queued(&pair.stores[0], &fresh)?);
    assert!(
        pair.stores[0]
            .direct_mesh_incoming()?
            .iter()
            .any(|(_, group)| group == offer.group())
    );
    pair.stores[0].mesh_tick()?;
    exchange(&pair)?;
    for store in &mut pair.stores {
        store.mesh_tick()?;
    }
    // Even a correctly addressed, newly signed envelope cannot use a
    // Welcome from an older setup. Reject before occupying this mailbox.
    let sender = &pair.stores[0].identity.node;
    let reader = &pair.stores[1].identity.node;
    let welcome = pair.stores[0].direct_mesh_outgoing()?.pop().unwrap();
    let mut envelope: crate::messages::MeshEnvelope = serde_json::from_slice(
        &gent_crypto::peer::direct::open(reader, &sender.public_key(), &welcome)?,
    )?;
    assert!(matches!(
        envelope.signal,
        crate::messages::MeshSignal::Welcome { .. }
    ));
    envelope.signal = crate::messages::MeshSignal::Welcome {
        packet: STANDARD.encode(historical.encode()?),
    };
    let stale = gent_crypto::peer::direct::seal(
        sender,
        &reader.public_key(),
        welcome.group(),
        &serde_json::to_vec(&envelope)?,
    )?;
    assert!(
        pair.stores[1]
            .receive_direct_mesh(&ids[0], &stale)
            .unwrap_err()
            .to_string()
            .contains("repair generation")
    );
    assert!(
        pair.stores[1]
            .direct_mesh_receipt(welcome.group())?
            .is_none()
    );
    exchange(&pair)?;
    // Fail after the mapping update, while reconstructing local registrations.
    pair.stores[0].db.execute_batch(
        "CREATE TRIGGER abort_repair BEFORE INSERT ON network_events
        WHEN NEW.announcement=1 BEGIN SELECT RAISE(ABORT,'test registration failure'); END;",
    )?;
    let err = pair.stores[0].mesh_tick().unwrap_err();
    assert!(
        err.to_string().contains("test registration failure"),
        "{err:#}"
    );
    assert_eq!(installed(&pair.stores[0])?, old);
    assert!(queued(&pair.stores[0], &fresh)?);
    pair.stores[1].mesh_tick()?;
    pair.reopen(0);
    pair.stores[0]
        .db
        .execute_batch("DROP TRIGGER abort_repair")?;
    pair.stores[0].mesh_tick()?;
    let new = installed(&pair.stores[0])?;
    assert_ne!(new.0, new.1);
    assert!(
        [&new.0, &new.1]
            .iter()
            .all(|g| *g != &old.0 && *g != &old.1)
    );
    assert_eq!(installed(&pair.stores[1])?, (new.1.clone(), new.0.clone()));
    assert!(queued(&pair.stores[0], &fresh)?);
    assert!(pair.stores[1].data_receive(&historical).is_err());
    assert!(pair.stores[0].data_prepare(&old.0).is_err());

    for i in 0..2 {
        pair.reopen(i);
        let s = &mut pair.stores[i];
        let counts = |s: &Store| {
            s.db.query_row(
                "SELECT (SELECT COUNT(*) FROM key_packages),(SELECT COUNT(*) FROM streams)",
                [],
                |r| Ok((r.get::<_, usize>(0)?, r.get::<_, usize>(1)?)),
            )
        };
        let before = counts(s)?;
        s.mesh_tick()?;
        assert_eq!(counts(s)?, before);
        assert!(
            s.db.prepare_cached("SELECT 1 FROM network_events WHERE peer=?1 AND announcement=1")?
                .exists([&ids[1 - i]])?
        );
    }
    pair.pump();
    let returned = pair.agent(0, AgentOp::Inbox)?;
    assert_eq!(
        returned
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["id"] == from_responder)
            .count(),
        1
    );
    let inbox = pair.agent(1, AgentOp::Inbox)?;
    let messages = inbox.as_array().unwrap();
    assert_eq!(messages.iter().filter(|m| m["id"] == uncertain).count(), 1);
    assert_eq!(messages.iter().filter(|m| m["id"] == fresh).count(), 1);
    Ok(())
}
