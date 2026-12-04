#![cfg(feature = "invitation")]
use gent_crypto::{
    configuration_log::WriteCapability,
    peer::{NodeSigner, envelope},
    *,
};
use gent_protocol::configuration_log::{Commit, Head, Header};
use uuid::Uuid;

const NOW: u64 = 1_800_000_000;

#[path = "peer_authority/hosting.rs"]
mod hosting;
#[path = "peer_authority/resume.rs"]
mod resume;

fn header(
    state: &VerifiedState,
    head: &Head,
    node: &NodeIdentity,
    next: &WriteCapability,
) -> Header {
    Header {
        version: 1,
        cluster: state.anchor().cluster_id.clone(),
        origin: node.id().into(),
        operation: Uuid::new_v4().to_string(),
        intent: [3; 32],
        previous: head.clone(),
        review_expires_at: None,
        next_write_key: next.public_key(),
    }
}

fn commit(state: &SignedState, key: &WriteCapability, next: &WriteCapability) -> Commit {
    key.seal_projected(
        state.state.peer.as_ref().unwrap().header.clone(),
        &envelope::seal(state, next).unwrap(),
        peer::log::projection(&state.state).unwrap(),
    )
    .unwrap()
}

fn fixture() -> (OwnerKey, Vec<NodeIdentity>, VerifiedState) {
    let owner = OwnerKey::generate().unwrap();
    let nodes: Vec<_> = (0..3).map(|_| NodeIdentity::generate().unwrap()).collect();
    let mut state = owner
        .create_cluster("private cluster", &nodes[0], "creating node", NOW)
        .unwrap();
    state
        .advance_history(&[state
            .delegate_configuration(&owner, nodes[0].id(), true, NOW)
            .unwrap()])
        .unwrap();
    for (i, node) in nodes.iter().enumerate().skip(1) {
        let request = node
            .request_enrollment(state.anchor(), state.checkpoint(), "peer", NOW)
            .unwrap();
        let next = if i == 1 {
            state.enroll_configurator(&owner, &request, request.fingerprint().unwrap(), NOW)
        } else {
            state.enroll(&owner, &request, request.fingerprint().unwrap(), NOW)
        }
        .unwrap();
        state.advance_history(&[next]).unwrap();
    }
    (owner, nodes, state)
}

fn recovery_edit(
    state: &VerifiedState,
    carrier: &str,
    child: &str,
) -> gent_protocol::ConfigurationEdit {
    gent_protocol::ConfigurationEdit::SuspendNodeWithRecovery {
        node_id: carrier.into(),
        at_revision: state.checkpoint().revision,
        expires_at: NOW + 30,
        moved: vec![],
        recovery: vec![gent_protocol::SuspensionRecovery {
            web_node: child.into(),
            carrier: carrier.into(),
            chats: vec![],
            reason: "no_standby".into(),
        }],
    }
}

#[test]
fn encrypted_migration_and_surviving_peer_administer_without_owner_secret() {
    let (owner, nodes, old) = fixture();
    let admission = WriteCapability::generate().unwrap();
    let next = WriteCapability::generate().unwrap();
    let initial = Head {
        sequence: old.checkpoint().revision,
        digest: [9; 32],
        write_key: admission.public_key(),
    };
    let candidate = old
        .migrate_to_peers(
            &owner,
            &nodes[0],
            header(&old, &initial, &nodes[0], &next),
            NOW,
        )
        .unwrap();
    let record = commit(&candidate, &admission, &next);
    let mut peer = envelope::open(&nodes[1], &old, &initial, &record).unwrap();
    let restricted = envelope::open(&nodes[2], &old, &initial, &record).unwrap();
    assert!(restricted.capability.is_none());
    assert!(peer.capability.is_some());
    assert_eq!(peer.state.state().nodes, old.state().nodes);
    assert_eq!(
        serde_json::to_value(&peer.state.state().policy).unwrap(),
        serde_json::to_value(&old.state().policy).unwrap()
    );
    assert!(peer.state.renew(&owner, NOW).is_err());
    assert!(
        old.clone()
            .advance_history(std::slice::from_ref(&candidate))
            .is_err()
    );
    assert!(
        old.clone()
            .apply_chain(std::slice::from_ref(&candidate), NOW)
            .is_err()
    );
    drop(owner); // No owner key participates in any subsequent operation.

    let newcomer = NodeIdentity::generate().unwrap();
    let request = newcomer
        .request_enrollment(
            peer.state.anchor(),
            peer.state.checkpoint(),
            "new peer",
            NOW,
        )
        .unwrap();
    let next = WriteCapability::generate().unwrap();
    let signer =
        NodeSigner::new(&nodes[1], header(&peer.state, &peer.head, &nodes[1], &next)).unwrap();
    let candidate = peer
        .state
        .enroll_configurator(&signer, &request, request.fingerprint().unwrap(), NOW)
        .unwrap();
    let record = commit(&candidate, peer.capability.as_ref().unwrap(), &next);
    peer = envelope::open(&nodes[1], &peer.state, &peer.head, &record).unwrap();
    assert!(peer.state.state().nodes[newcomer.id()].can_configure);

    // The creating node can be removed without electing or handing off an owner.
    let next = WriteCapability::generate().unwrap();
    let signer =
        NodeSigner::new(&nodes[1], header(&peer.state, &peer.head, &nodes[1], &next)).unwrap();
    let candidate = peer.state.revoke_node(&signer, nodes[0].id(), NOW).unwrap();
    let record = commit(&candidate, peer.capability.as_ref().unwrap(), &next);
    assert!(envelope::open(&nodes[0], &peer.state, &peer.head, &record).is_err());
    peer = envelope::open(&nodes[1], &peer.state, &peer.head, &record).unwrap();
    assert!(peer.state.state().retired_nodes.contains(nodes[0].id()));
    let next = WriteCapability::generate().unwrap();
    let signer =
        NodeSigner::new(&nodes[1], header(&peer.state, &peer.head, &nodes[1], &next)).unwrap();
    assert!(peer.state.renew(&signer, NOW + MAX_STATE_LIFETIME).is_ok());
}

#[test]
fn restrictions_rotation_and_committed_head_are_enforced() {
    let (owner, nodes, old) = fixture();
    let admission = WriteCapability::generate().unwrap();
    let next = WriteCapability::generate().unwrap();
    let initial = Head {
        sequence: old.checkpoint().revision,
        digest: [9; 32],
        write_key: admission.public_key(),
    };
    let candidate = old
        .migrate_to_peers(
            &owner,
            &nodes[0],
            header(&old, &initial, &nodes[0], &next),
            NOW,
        )
        .unwrap();
    let record = commit(&candidate, &admission, &next);
    let peer = envelope::open(&nodes[1], &old, &initial, &record).unwrap();
    let restricted_signer = NodeSigner::new(
        &nodes[2],
        header(
            &peer.state,
            &peer.head,
            &nodes[2],
            &WriteCapability::generate().unwrap(),
        ),
    )
    .unwrap();
    assert!(peer.state.renew(&restricted_signer, NOW).is_err());

    let rotated = WriteCapability::generate().unwrap();
    let signer = NodeSigner::new(
        &nodes[0],
        header(&peer.state, &peer.head, &nodes[0], &rotated),
    )
    .unwrap();
    let restriction = peer
        .state
        .delegate_configuration(&signer, nodes[1].id(), false, NOW)
        .unwrap();
    let record = commit(&restriction, &next, &rotated);
    let restricted = envelope::open(&nodes[1], &peer.state, &peer.head, &record).unwrap();
    assert!(restricted.capability.is_none());
    let signer = NodeSigner::new(
        &nodes[1],
        header(
            &restricted.state,
            &restricted.head,
            &nodes[1],
            &WriteCapability::generate().unwrap(),
        ),
    )
    .unwrap();
    assert!(restricted.state.renew(&signer, NOW).is_err());
    let mut wrong_head = peer.head.clone();
    wrong_head.digest[0] ^= 1;
    assert!(envelope::open(&nodes[1], &peer.state, &wrong_head, &record).is_err());
    assert!(envelope::open(&nodes[1], &restricted.state, &restricted.head, &record).is_err());
    let mut tampered = record.clone();
    tampered.signature[0] ^= 1;
    assert!(envelope::open(&nodes[1], &peer.state, &peer.head, &tampered).is_err());
    let mut tampered = restriction;
    tampered.state.name = "forged".into();
    let record = commit(&tampered, &next, &rotated);
    assert!(envelope::open(&nodes[1], &peer.state, &peer.head, &record).is_err());
}

#[test]
fn suspension_rotates_write_access_and_verifies_the_previous_signer() {
    use ed25519_dalek::{Signer, SigningKey};

    let (owner, nodes, old) = fixture();
    let admission = WriteCapability::generate().unwrap();
    let initial = Head {
        sequence: old.checkpoint().revision,
        digest: [9; 32],
        write_key: admission.public_key(),
    };
    let key = WriteCapability::generate().unwrap();
    let migration = old
        .migrate_to_peers(
            &owner,
            &nodes[0],
            header(&old, &initial, &nodes[0], &key),
            NOW,
        )
        .unwrap();
    let active = envelope::open(
        &nodes[1],
        &old,
        &initial,
        &commit(&migration, &admission, &key),
    )
    .unwrap();
    let next = WriteCapability::generate().unwrap();
    let signer = NodeSigner::new(
        &nodes[0],
        header(&active.state, &active.head, &nodes[0], &next),
    )
    .unwrap();
    let suspension = active
        .state
        .set_node_suspended(&signer, nodes[1].id(), true, NOW)
        .unwrap();
    assert!(
        active
            .state
            .set_node_suspended(&signer, nodes[0].id(), true, NOW)
            .is_err()
    );
    let mut forged = suspension.clone();
    let peer = forged.state.peer.as_mut().unwrap();
    peer.header.origin = nodes[1].id().into();
    peer.signer = nodes[1].public_key();
    let mut input = b"gent/cluster-state/v1\0".to_vec();
    input.extend(serde_jcs::to_vec(&forged.state).unwrap());
    forged.signature = SigningKey::from_bytes(&nodes[1].expose_secret())
        .sign(&input)
        .to_bytes()
        .to_vec();
    assert!(
        envelope::open(
            &nodes[0],
            &active.state,
            &active.head,
            &commit(&forged, &key, &next)
        )
        .is_err()
    );
    let request = peer::Request {
        origin: nodes[1].id().to_owned(),
        id: Uuid::new_v4().to_string(),
        fingerprint: "1".repeat(64),
        rejection: None,
    };
    let delegated = NodeSigner::new(
        &nodes[0],
        header(&active.state, &active.head, &nodes[0], &next),
    )
    .unwrap()
    .with_request(request)
    .unwrap();
    assert!(
        active
            .state
            .set_node_suspended(&delegated, nodes[1].id(), true, NOW)
            .is_err()
    );
    let paused = envelope::open(
        &nodes[1],
        &active.state,
        &active.head,
        &commit(&suspension, &key, &next),
    )
    .unwrap();
    let offer = |state: &VerifiedState| peer_invitation(state, &nodes[1]);
    let issued = offer(&active.state).unwrap();
    assert!(offer(&paused.state).is_err());
    assert!(
        issued
            .invitation()
            .offer()
            .verify_current(&paused.state, NOW)
            .is_err()
    );
    assert!(paused.capability.is_none());
    assert!(
        paused
            .state
            .authorize_node(nodes[1].id(), &nodes[1].public_key(), NOW)
            .unwrap()
            .can_configure
    );
    assert!(!paused.state.may_exchange_data(nodes[1].id()));

    let restored_key = WriteCapability::generate().unwrap();
    let unauthorized = NodeSigner::new(
        &nodes[1],
        header(&paused.state, &paused.head, &nodes[1], &restored_key),
    )
    .unwrap();
    assert!(
        paused
            .state
            .set_node_suspended(&unauthorized, nodes[1].id(), false, NOW)
            .is_err()
    );
    let signer = NodeSigner::new(
        &nodes[0],
        header(&paused.state, &paused.head, &nodes[0], &restored_key),
    )
    .unwrap();
    assert!(
        paused
            .state
            .set_node_suspended(&signer, nodes[0].id(), true, NOW)
            .is_err()
    );
    let resume = paused
        .state
        .set_node_suspended(&signer, nodes[1].id(), false, NOW)
        .unwrap();

    // An independently signed record must fail at the receiver even if the
    // suspended member obtains a copy of the current log admission key.
    let mut forged = resume.clone();
    let peer = forged.state.peer.as_mut().unwrap();
    peer.header.origin = nodes[1].id().into();
    peer.signer = nodes[1].public_key();
    let mut input = b"gent/cluster-state/v1\0".to_vec();
    input.extend(serde_jcs::to_vec(&forged.state).unwrap());
    forged.signature = SigningKey::from_bytes(&nodes[1].expose_secret())
        .sign(&input)
        .to_bytes()
        .to_vec();
    let result = envelope::open(
        &nodes[0],
        &paused.state,
        &paused.head,
        &commit(&forged, &next, &restored_key),
    );
    assert!(
        result
            .err()
            .unwrap()
            .to_string()
            .contains("not authorized by prior state")
    );

    let resumed = envelope::open(
        &nodes[1],
        &paused.state,
        &paused.head,
        &commit(&resume, &next, &restored_key),
    )
    .unwrap();
    assert!(
        issued
            .invitation()
            .offer()
            .verify_current(&resumed.state, NOW)
            .is_err()
    );
    offer(&resumed.state)
        .unwrap()
        .invitation()
        .offer()
        .verify_current(&resumed.state, NOW)
        .unwrap();
    assert!(resumed.capability.is_some());
    assert_eq!(
        resumed.state.data_revision_floor(nodes[1].id()),
        Some(resumed.head.sequence)
    );
}

#[test]
fn suspended_carrier_and_logical_member_have_independent_data_intervals() {
    let (owner, nodes, mut state) = fixture();
    let host = nodes[0].id();
    let child = nodes[1].id();
    let host_child = state.host_node(&owner, child, host, NOW).unwrap();
    state.advance_history(&[host_child]).unwrap();
    assert_eq!(state.data_revision_floor(child), Some(0));
    for (node, suspend, child_active, host_active) in [
        (host, true, false, false),
        (child, true, false, false),
        (host, false, false, true),
        (child, false, true, true),
    ] {
        let update = if node == host && suspend {
            assert!(state.set_node_suspended(&owner, node, true, NOW).is_err());
            state.suspend_reviewed_node(&owner, &recovery_edit(&state, host, child), NOW)
        } else {
            state.set_node_suspended(&owner, node, suspend, NOW)
        }
        .unwrap();
        state.advance_history(&[update]).unwrap();
        assert_eq!(state.may_exchange_data(child), child_active);
        assert_eq!(state.may_exchange_data(host), host_active);
    }
    assert_eq!(
        state.data_revision_floor(child),
        Some(state.checkpoint().revision)
    );
    assert!(!state.may_exchange_data("unknown"));
}

fn peer_invitation(
    state: &VerifiedState,
    node: &NodeIdentity,
) -> anyhow::Result<invitation::OwnerInvitation> {
    invitation::OwnerInvitation::issue_peer(
        state,
        node,
        invitation::Options {
            service: invitation::ServiceBinding {
                account_id: Uuid::new_v4().to_string(),
                account_origin: "https://account.example".into(),
                relay_origin: "https://relay.example".into(),
            },
            purpose: invitation::Purpose::NewNode,
            can_configure: true,
            replaces: None,
        },
        NOW,
    )
}
