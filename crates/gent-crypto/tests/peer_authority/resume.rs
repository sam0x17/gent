use super::*;

fn delta_header(state: &VerifiedState, head: &Head, node: &NodeIdentity) -> Header {
    Header {
        version: 2,
        cluster: state.anchor().cluster_id.clone(),
        previous: head.clone(),
        origin: node.id().into(),
        operation: Uuid::new_v4().to_string(),
        intent: [7; 32],
        review_expires_at: None,
        next_write_key: head.write_key,
    }
}

#[test]
fn restricted_member_resumes_consecutive_targets_and_recovers_writer_with_only_a_certificate() {
    let (owner, nodes, mut old) = fixture();
    let extra = NodeIdentity::generate().unwrap();
    let request = extra
        .request_enrollment(old.anchor(), old.checkpoint(), "extra", NOW)
        .unwrap();
    old.advance_history(&[old
        .enroll(&owner, &request, request.fingerprint().unwrap(), NOW)
        .unwrap()])
        .unwrap();
    let first = WriteCapability::generate().unwrap();
    let initial = Head {
        sequence: old.checkpoint().revision,
        digest: [2; 32],
        write_key: first.public_key(),
    };
    let next = WriteCapability::generate().unwrap();
    let migration = old
        .migrate_to_peers(
            &owner,
            &nodes[0],
            header(&old, &initial, &nodes[0], &next),
            NOW,
        )
        .unwrap();
    let mut writer = envelope::open(
        &nodes[0],
        &old,
        &initial,
        &commit(&migration, &first, &next),
    )
    .unwrap();
    let mut cert = None;
    for target in [nodes[1].id(), extra.id()] {
        let rotation = WriteCapability::generate().unwrap();
        let signer = NodeSigner::new(
            &nodes[0],
            header(&writer.state, &writer.head, &nodes[0], &rotation),
        )
        .unwrap();
        let update = writer
            .state
            .set_node_suspended(&signer, target, true, NOW)
            .unwrap();
        let record = commit(&update, writer.capability.as_ref().unwrap(), &rotation);
        let suspended = envelope::open(&nodes[1], &writer.state, &writer.head, &record).unwrap();
        assert!(suspended.capability.is_none());
        cert = suspended.writer_certificate;
        let restricted = envelope::open(&nodes[2], &writer.state, &writer.head, &record).unwrap();
        assert!(restricted.capability.is_none() && restricted.writer_certificate.is_none());
        writer = envelope::open(&nodes[0], &writer.state, &writer.head, &record).unwrap();
    }
    let mut state = writer.state;
    let mut head = writer.head;
    drop(writer.capability);
    let baseline = state.checkpoint().revision;
    let expired = state.state().expires_at + 1;
    assert!(state.require_fresh(expired).is_err());
    for (step, target) in [extra.id(), nodes[1].id()].into_iter().enumerate() {
        let header = delta_header(&state, &head, &nodes[2]);
        let delta = state
            .resume_commit(&nodes[2], header, target, baseline)
            .unwrap();
        let projection = peer::log::projection(state.state()).unwrap().unwrap();
        let expected_policy = peer::log::resume_policy(&projection, &delta).unwrap();
        assert!(delta.ciphertext.is_empty());
        let prior = state.clone();
        let new_head = state.apply_resume_commit(&delta, &head).unwrap();
        assert_eq!(
            peer::log::projection(state.state()).unwrap(),
            Some(expected_policy)
        );
        let mut forged = delta.clone();
        forged.ciphertext = "unauthorized bytes".into();
        assert!(prior.clone().apply_resume_commit(&forged, &head).is_err());
        assert!(state.apply_resume_commit(&delta, &new_head).is_err());
        let mut changed = state.signed().clone();
        changed.state.name = "substituted state".into();
        assert!(changed.verified_checkpoint(state.anchor()).is_err());
        assert_eq!(new_head.write_key, head.write_key);
        head = new_head;
        state = VerifiedState::restore(
            state.anchor().clone(),
            state.checkpoint().clone(),
            SignedState::decode(&state.signed().encode().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(state.resume_base_revision(), baseline);
        assert!(state.require_fresh(expired).is_err());
        assert_eq!(state.resume_records().count(), step + 1);
        assert_eq!(
            state.signed().verified_checkpoint(state.anchor()).unwrap(),
            *state.checkpoint()
        );
    }

    let rotation = WriteCapability::generate().unwrap();
    let header = header(&state, &head, &nodes[1], &rotation);
    let signer = NodeSigner::new(&nodes[1], header.clone()).unwrap();
    let signed = state
        .rename_node(&signer, nodes[1].id(), "restored writer", expired)
        .unwrap();
    let ciphertext = envelope::seal(&signed, &rotation).unwrap();
    let projection = peer::log::projection(&signed.state).unwrap();
    let cert = cert.unwrap();
    assert!(
        nodes[2]
            .seal_certified(
                header.clone(),
                &ciphertext,
                projection.clone(),
                cert.clone()
            )
            .is_err()
    );
    let record = nodes[1]
        .seal_certified(header, &ciphertext, projection, cert)
        .unwrap();
    let next = envelope::open(&nodes[1], &state, &head, &record).unwrap();
    assert!(next.capability.is_some());
    next.state.require_fresh(expired).unwrap();
    assert!(next.writer_certificate.is_none());
    assert!(next.state.signed().resume_proof.is_none());
    assert_eq!(
        next.state.state().nodes[nodes[1].id()].name,
        "restored writer"
    );
}

#[test]
fn changing_carrier_keeps_a_durable_floor_even_when_old_carrier_is_suspended() {
    let (owner, nodes, mut state) = fixture();
    let (old, child, new) = (nodes[0].id(), nodes[1].id(), nodes[2].id());
    state
        .advance_history(&[state.host_node(&owner, child, old, NOW).unwrap()])
        .unwrap();
    state
        .advance_history(&[state
            .suspend_reviewed_node(&owner, &recovery_edit(&state, old, child), NOW)
            .unwrap()])
        .unwrap();
    assert_eq!(state.data_revision_floor(child), None);
    state
        .advance_history(&[state.host_node(&owner, child, new, NOW).unwrap()])
        .unwrap();
    let after_move = state.checkpoint().revision;
    assert_eq!(state.data_revision_floor(child), Some(after_move));
    let policy = peer::log::projection(state.state()).unwrap().unwrap();
    assert_eq!(policy.generation, after_move);
    assert_eq!(policy.members[child].revision, after_move);
    assert!(policy.active(child));
    assert!(state.host_node(&owner, child, old, NOW).is_err());
    assert_eq!(state.data_revision_floor(child), Some(after_move));
    state
        .advance_history(&[state.set_node_suspended(&owner, old, false, NOW).unwrap()])
        .unwrap();
    state
        .advance_history(&[state.host_node(&owner, child, old, NOW).unwrap()])
        .unwrap();
    state
        .advance_history(&[state.host_node(&owner, child, new, NOW).unwrap()])
        .unwrap();
    let restored = VerifiedState::restore(
        state.anchor().clone(),
        state.checkpoint().clone(),
        state.signed().clone(),
    )
    .unwrap();
    assert_eq!(
        restored.data_revision_floor(child),
        Some(state.checkpoint().revision)
    );
    assert!(restored.data_revision_floor(child).unwrap() > after_move);
}

#[test]
fn hosted_admin_loses_write_key_and_old_resume_pin_when_carrier_is_suspended() {
    let (owner, nodes, mut state) = fixture();
    let (writer, child, carrier) = (&nodes[0], &nodes[1], &nodes[2]);
    state
        .advance_history(&[state
            .host_node(&owner, child.id(), carrier.id(), NOW)
            .unwrap()])
        .unwrap();
    let target = NodeIdentity::generate().unwrap();
    let request = target
        .request_enrollment(state.anchor(), state.checkpoint(), "target", NOW)
        .unwrap();
    state
        .advance_history(&[state
            .enroll(&owner, &request, request.fingerprint().unwrap(), NOW)
            .unwrap()])
        .unwrap();
    state
        .advance_history(&[state
            .set_node_suspended(&owner, target.id(), true, NOW)
            .unwrap()])
        .unwrap();
    let old_pin = state.checkpoint().revision;
    let bootstrap = WriteCapability::generate().unwrap();
    let initial = Head {
        sequence: old_pin,
        digest: [5; 32],
        write_key: bootstrap.public_key(),
    };
    let first = WriteCapability::generate().unwrap();
    let migration = state
        .migrate_to_peers(
            &owner,
            writer,
            header(&state, &initial, writer, &first),
            NOW,
        )
        .unwrap();
    let migrated = envelope::open(
        writer,
        &state,
        &initial,
        &commit(&migration, &bootstrap, &first),
    )
    .unwrap();

    let next = WriteCapability::generate().unwrap();
    let self_move =
        NodeSigner::new(child, header(&migrated.state, &migrated.head, child, &next)).unwrap();
    assert!(
        migrated
            .state
            .host_node(&self_move, child.id(), target.id(), NOW)
            .is_err()
    );
    let request = peer::Request {
        origin: child.id().into(),
        id: Uuid::new_v4().to_string(),
        fingerprint: "a".repeat(64),
        rejection: None,
    };
    let signer = NodeSigner::new(
        writer,
        header(&migrated.state, &migrated.head, writer, &next),
    )
    .unwrap();
    let edit = recovery_edit(&migrated.state, carrier.id(), child.id());
    let mut reviewed = header(&migrated.state, &migrated.head, writer, &next);
    reviewed.review_expires_at = Some(NOW + 30);
    let mut receipt = request.clone();
    receipt.origin = writer.id().into();
    receipt.fingerprint = format!(
        "{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&edit).unwrap())
    );
    let approved = NodeSigner::new(writer, reviewed)
        .unwrap()
        .with_request(receipt)
        .unwrap();
    let update = migrated
        .state
        .suspend_reviewed_node(&approved, &edit, NOW)
        .unwrap();
    let delegated = signer.with_request(request.clone()).unwrap();
    assert!(
        migrated
            .state
            .host_node(&delegated, child.id(), target.id(), NOW)
            .is_err()
    );
    let record = commit(&update, &first, &next);
    let mut hosted = envelope::open(child, &migrated.state, &migrated.head, &record).unwrap();
    assert!(hosted.capability.is_none());
    assert_eq!(
        hosted.writer_certificate.as_ref().unwrap().key,
        child.public_key()
    );
    let blocked =
        NodeSigner::new(child, header(&hosted.state, &hosted.head, child, &first)).unwrap();
    assert!(hosted.state.renew(&blocked, NOW).is_err());
    let delegated = NodeSigner::new(writer, header(&hosted.state, &hosted.head, writer, &first))
        .unwrap()
        .with_request(request)
        .unwrap();
    assert!(hosted.state.renew(&delegated, NOW).is_err());
    assert!(
        hosted
            .state
            .resume_commit(
                child,
                delta_header(&hosted.state, &hosted.head, child),
                target.id(),
                old_pin
            )
            .is_err()
    );

    let delta = hosted
        .state
        .resume_commit(
            writer,
            delta_header(&hosted.state, &hosted.head, writer),
            carrier.id(),
            hosted.head.sequence,
        )
        .unwrap();
    let head = hosted
        .state
        .apply_resume_commit(&delta, &hosted.head)
        .unwrap();
    let after_resume = head.sequence;
    let mover = NodeSigner::new(writer, header(&hosted.state, &head, writer, &first)).unwrap();
    let move_host = hosted
        .state
        .host_node(&mover, child.id(), writer.id(), NOW)
        .unwrap();
    for (moved, stale_pin) in [(false, old_pin), (true, after_resume)] {
        let (state, head) = if moved {
            let opened = envelope::open(
                child,
                &hosted.state,
                &head,
                &commit(&move_host, &next, &first),
            )
            .unwrap();
            (opened.state, opened.head)
        } else {
            (hosted.state.clone(), head.clone())
        };
        let header = delta_header(&state, &head, child);
        assert!(
            state
                .resume_commit(child, header.clone(), target.id(), stale_pin)
                .is_err()
        );
        let mut current = state
            .resume_commit(child, header, target.id(), head.sequence)
            .unwrap();
        let policy = peer::log::projection(state.state()).unwrap().unwrap();
        let expected = peer::log::resume_policy(&policy, &current).unwrap();
        let mut resumed = state.clone();
        resumed.apply_resume_commit(&current, &head).unwrap();
        assert_eq!(
            peer::log::projection(resumed.state()).unwrap(),
            Some(expected)
        );
        current.resume.as_mut().unwrap().at_revision = stale_pin;
        assert!(peer::log::resume_policy(&policy, &current).is_err());
    }
}
