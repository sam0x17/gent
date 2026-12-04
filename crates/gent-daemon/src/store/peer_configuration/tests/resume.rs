use super::*;

#[test]
fn resume_retries_and_enrollment_snapshots_preserve_the_verified_head() {
    let mut f = Fixture::new();
    f.activate();
    let target = f.peer.id().to_owned();
    let pause = |suspended| ConfigurationEdit::SetNodeSuspended {
        node_id: target.clone(),
        suspended,
        at_revision: None,
    };
    let suspended = configure(&mut f.store, pause(true));
    let id = uuid::Uuid::new_v4().to_string();
    let result = f
        .store
        .execute(Request::Owner {
            credential: f.credential.clone(),
            action: OwnerOp::Configure {
                request_id: id.clone(),
                edit: pause(false),
            },
        })
        .unwrap();
    assert_eq!(result["state"], "queued");
    let resume = f.store.prepare_configuration_proposal(&id).unwrap();
    f = f.restart();
    assert_eq!(f.store.prepare_configuration_proposal(&id).unwrap(), resume);
    f.store.accept_configuration_commit(&resume).unwrap();
    let state = f.store.identity.state(&f.store.db).unwrap();
    let (_home, mut enrolled) = connected_home(&f.peer, &state, Some(&suspended));
    assert_eq!(
        enrolled.configuration_log_head().unwrap(),
        f.store.configuration_log_head().unwrap()
    );
    assert_eq!(
        enrolled
            .configuration_record(state.resume_base_revision())
            .unwrap(),
        Some(suspended)
    );
    // The joined administrator can exercise its restored grant without the suspending writer.
    let next = configure(
        &mut enrolled,
        ConfigurationEdit::RenameNode {
            name: "restored".into(),
        },
    );
    f.store.accept_configuration_commit(&next).unwrap();
}

#[test]
fn resume_with_an_already_decided_logical_id_preserves_the_original_result() {
    let mut f = Fixture::new();
    f.activate();
    let target = f.peer.id().to_owned();
    configure(
        &mut f.store,
        ConfigurationEdit::SetNodeSuspended {
            node_id: target.clone(),
            suspended: true,
            at_revision: None,
        },
    );
    let id = f.queue("other operation");
    let state = f.store.identity.state(&f.store.db).unwrap();
    let head = f.store.configuration_log_head().unwrap().unwrap();
    let header = Header {
        version: 2,
        cluster: state.anchor().cluster_id.clone(),
        origin: f.store.identity.node.id().into(),
        operation: id.clone(),
        intent: [1; 32],
        review_expires_at: None,
        next_write_key: head.write_key,
        previous: head,
    };
    let delta = state
        .resume_commit(
            &f.store.identity.node,
            header,
            &target,
            state.checkpoint().revision,
        )
        .unwrap();
    let prior = serde_json::to_vec(&crate::messages::EditResult::Applied {
        checkpoint: state.checkpoint().clone(),
    })
    .unwrap();
    let fingerprint = configuration::fingerprint(&ConfigurationEdit::RenameNode {
        name: "other operation".into(),
    })
    .unwrap();
    f.store
        .db
        .execute(
            "INSERT INTO peer_configuration_decisions VALUES(?1,?2,?3,?4)",
            params![f.store.identity.node.id(), id, fingerprint, prior],
        )
        .unwrap();
    let receipt = f.store.accept_configuration_commit(&delta).unwrap();
    f = f.restart();
    assert_eq!(
        f.store.accept_configuration_commit(&delta).unwrap(),
        receipt
    );
    assert!(
        f.store
            .identity
            .state(&f.store.db)
            .unwrap()
            .may_exchange_data(&target)
    );
    let original: Vec<u8> = f
        .store
        .db
        .query_row(
            "SELECT result FROM peer_configuration_decisions WHERE origin=?1 AND id=?2",
            params![f.store.identity.node.id(), id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(original, prior);
    let local: Vec<u8> = f
        .store
        .db
        .query_row(
            "SELECT result FROM configuration_edits WHERE origin=?1 AND id=?2",
            params![f.store.identity.node.id(), id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(local, prior);
    assert!(
        !f.store
            .pending_configuration_proposals()
            .unwrap()
            .contains(&id)
    );
}
