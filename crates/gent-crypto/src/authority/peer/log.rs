//! Public transport policy bound to an ordered configuration commit.
use super::*;
use gent_protocol::configuration_log::SuspensionPolicy;

pub fn projection(state: &ClusterState) -> Result<Option<SuspensionPolicy>> {
    if state.suspension_generation == 0 {
        return Ok(None);
    }
    let members = state
        .nodes
        .iter()
        .map(|(id, member)| {
            (
                id.clone(),
                gent_protocol::configuration_log::TransportMember {
                    key: member.signing_key,
                    host: member.hosted_by.clone(),
                    suspended: member.suspended,
                    revision: member.transport_interval(),
                },
            )
        })
        .collect();
    Ok(Some(SuspensionPolicy {
        generation: state.suspension_generation,
        members,
    }))
}

/// Derive the single allowed service-visible mutation from a verified delta.
/// The caller checks the admission signature and compares the entire prior head.
pub fn resume_policy(previous: &SuspensionPolicy, commit: &Commit) -> Result<SuspensionPolicy> {
    let delta = commit.resume.as_ref().context("missing resume delta")?;
    let actor = &commit.header.origin;
    let origin = previous
        .members
        .get(actor)
        .context("unknown resume origin")?;
    let target = previous
        .members
        .get(&delta.target)
        .context("unknown resume target")?;
    let carrier = previous
        .members
        .get(origin.host.as_ref().unwrap_or(actor))
        .context("unknown resume origin carrier")?;
    authorize_resume(
        commit,
        origin.key,
        (!origin.suspended && !carrier.suspended).then_some(origin.revision.max(carrier.revision)),
        target.suspended.then_some(target.revision),
    )?;
    let mut result = previous.clone();
    result.generation = commit
        .header
        .previous
        .sequence
        .checked_add(1)
        .context("configuration exhausted")?;
    let member = result
        .members
        .get_mut(&delta.target)
        .context("unknown resume target")?;
    member.suspended = false;
    member.revision = result.generation;
    Ok(result)
}

pub(super) fn authorize_resume(
    commit: &Commit,
    origin_key: PublicKey,
    active_origin_floor: Option<u64>,
    suspended_target_floor: Option<u64>,
) -> Result<()> {
    let delta = commit.resume.as_ref().context("missing resume delta")?;
    let origin = active_origin_floor.context("resume origin is suspended")?;
    let target = suspended_target_floor.context("resume target is active")?;
    ensure!(
        commit.header.origin != delta.target
            && origin_key == delta.signer
            && (origin.max(target)..=commit.header.previous.sequence).contains(&delta.at_revision),
        "stale or unauthorized resume"
    );
    Ok(())
}
