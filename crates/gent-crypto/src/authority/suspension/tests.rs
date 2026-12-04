use super::*;
use gent_protocol::{ConfigurationEdit, SuspensionRecovery};
use peer::ConfigurationSigner;

#[test]
fn historical_carrier_suspension_replays_but_new_signatures_require_the_exact_review() -> Result<()>
{
    let now = 1_800_000_000;
    let owner = OwnerKey::generate()?;
    let carrier = NodeIdentity::generate()?;
    let mut prior = owner.create_cluster("test", &carrier, "native", now)?;
    let mut recovery = Vec::new();
    for name in ["one", "two"] {
        let web = NodeIdentity::generate()?;
        let request = web.request_enrollment(prior.anchor(), prior.checkpoint(), name, now)?;
        prior.advance_history(&[prior.enroll(&owner, &request, request.fingerprint()?, now)?])?;
        prior.advance_history(&[prior.host_node(&owner, web.id(), carrier.id(), now)?])?;
        recovery.push(SuspensionRecovery {
            web_node: web.id().into(),
            carrier: carrier.id().into(),
            chats: vec![],
            reason: "no_standby".into(),
        });
    }
    recovery.sort_by(|a, b| a.web_node.cmp(&b.web_node));
    // Recreate the pre-review owner signature using the original envelope and
    // signature domain. No review marker or timestamp is added during replay.
    let mut historical = prior.renew(&owner, now)?.state;
    let member = historical.nodes.get_mut(carrier.id()).unwrap();
    member.suspended = true;
    member.suspension_revision = historical.revision;
    historical.suspension_generation = historical.revision;
    assert!(owner.sign_revision(&prior, historical.clone()).is_err());
    assert!(
        prior
            .set_node_suspended(&owner, carrier.id(), true, now)
            .is_err()
    );
    let bytes = owner.sign(historical)?.encode()?;
    let decoded = SignedState::decode(&bytes)?;
    let mut replica = prior.clone();
    replica.advance_history(&[decoded])?;
    assert!(!replica.may_exchange_data(carrier.id()));
    let restored = VerifiedState::restore(
        prior.anchor().clone(),
        replica.checkpoint().clone(),
        replica.signed().clone(),
    )?;
    assert_eq!(restored.checkpoint(), replica.checkpoint());
    let review = |entries| ConfigurationEdit::SuspendNodeWithRecovery {
        node_id: carrier.id().into(),
        at_revision: prior.checkpoint().revision,
        expires_at: now + 30,
        moved: vec![],
        recovery: entries,
    };
    assert!(
        prior
            .suspend_reviewed_node(&owner, &review(recovery[..1].to_vec()), now)
            .is_err()
    );
    let complete = review(recovery);
    assert!(
        prior
            .suspend_reviewed_node(&owner, &complete, now + 30)
            .is_err()
    );
    assert_eq!(
        prior
            .suspend_reviewed_node(&owner, &complete, now)?
            .encode()?,
        bytes
    );
    // Before guarded assignment, new hosted routes could also land on a
    // suspended parent. Replicas still verify that historical transport floor.
    let extra = NodeIdentity::generate()?;
    let r = extra.request_enrollment(replica.anchor(), replica.checkpoint(), "extra", now)?;
    replica.advance_history(&[replica.enroll(&owner, &r, r.fingerprint()?, now)?])?;
    assert!(
        replica
            .host_node(&owner, extra.id(), carrier.id(), now)
            .is_err()
    );
    let mut old_route = replica.renew(&owner, now)?.state;
    let child = old_route.nodes.get_mut(extra.id()).unwrap();
    child.hosted_by = Some(carrier.id().into());
    child.transport_revision = old_route.revision;
    old_route.suspension_generation = old_route.revision;
    assert!(owner.sign_revision(&replica, old_route.clone()).is_err());
    replica.advance_history(&[owner.sign(old_route)?])?;
    assert_eq!(replica.data_revision_floor(extra.id()), None);
    Ok(())
}
