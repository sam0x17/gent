//! Pin suspension edits to the membership interval in which they were requested.
use super::*;
use std::collections::BTreeMap;

const ORDERED_REQUIRED: &str = "suspension requires ordered peer configuration and a node-bound relay with suspension support; update Gent and run gent cluster upgrade";

pub(in crate::store) fn delegatable(edit: &ConfigurationEdit) -> bool {
    administration::edit_identity(edit).is_some()
}

pub(super) fn routing_capability(edit: &ConfigurationEdit) -> u8 {
    match edit {
        ConfigurationEdit::SetNodeSuspended {
            suspended: true, ..
        }
        | ConfigurationEdit::SuspendNodeAfterMigration { .. }
        | ConfigurationEdit::SuspendNodeWithRecovery { .. } => {
            crate::messages::wire::WEB_SUSPENSION_REVIEW_CAPABILITY
        }
        ConfigurationEdit::SetNodeSuspended {
            suspended: false, ..
        } => crate::messages::wire::NODE_SUSPENSION_CAPABILITY,
        _ => crate::messages::wire::configuration_version(edit),
    }
}

pub(super) fn pin(
    db: &Connection,
    state: &VerifiedState,
    origin: &str,
    id: &str,
    edit: &mut ConfigurationEdit,
) -> Result<()> {
    if let ConfigurationEdit::SetNodeSuspended { at_revision, .. } = edit
        && at_revision.is_none()
    {
        // On retry use the original pin even if the node has changed state.
        let previous: Option<u64> = db.query_row(
            "SELECT json_extract(edit,'$.at_revision') FROM configuration_edits WHERE origin=?1 AND id=?2",
            params![origin,id], |row| row.get(0)
        ).optional()?.flatten();
        *at_revision = Some(previous.unwrap_or(state.checkpoint().revision));
    }
    Ok(())
}

impl StoreSession<'_> {
    pub(in crate::store) fn check_web_suspension_support(&self, target: &str) -> Result<()> {
        let state = self.state.state();
        ensure!(state.peer.is_some(), ORDERED_REQUIRED);
        self.state.require_fresh(self.timestamp.try_into()?)?;
        let local = self.identity.node.id();
        ensure!(
            self.identity.can_administer(&self.state)
                && state
                    .nodes
                    .get(local)
                    .is_some_and(|n| n.hosted_by.is_none()),
            "web suspension review requires an active native administrator"
        );
        ensure!(target != local, "nodes cannot suspend or resume themselves");
        let member = state
            .nodes
            .get(target)
            .context("unknown suspension target")?;
        ensure!(
            member.hosted_by.is_none() && !member.suspended,
            "web suspension review requires an active native target"
        );
        self.check_suspension_readers(
            target,
            crate::messages::wire::WEB_SUSPENSION_REVIEW_CAPABILITY,
        )
    }

    fn check_suspension_readers(&self, target: &str, required: u8) -> Result<()> {
        // Each remaining active native replica must decode the ordered header.
        // The suspended target can upgrade before catching up.
        for (id, peer) in &self.state.state().nodes {
            if id != target
                && id != self.identity.node.id()
                && !peer.suspended
                && peer.hosted_by.is_none()
            {
                ensure!(
                    self.last_wire_version(id, &peer.signing_key)?
                        .is_some_and(|v| v >= required),
                    "update and reconnect {} ({id}), then refresh nodes so it can confirm suspension support at protocol {required}",
                    peer.name
                );
            }
        }
        Ok(())
    }

    pub(in crate::store) fn authorize_suspension(
        &self,
        origin: &str,
        edit: &ConfigurationEdit,
    ) -> Result<()> {
        let origin_floor = self
            .state
            .data_revision_floor(origin)
            .context("configuration origin is suspended or no longer enrolled")?;
        if let ConfigurationEdit::HostNode { node_id, parent } = edit {
            let state = self.state.state();
            // Fence a suspended destination before queuing. Ordinary hosting
            // errors are recorded by the configuration writer for exact retries.
            if state
                .nodes
                .get(parent)
                .is_some_and(|member| member.suspended)
            {
                state.check_carrier_assignment(node_id, parent)?;
            }
            ensure!(
                node_id != origin || self.state.may_exchange_data(parent),
                "nodes cannot suspend themselves by changing carrier"
            );
        }
        let (node_id, suspended, at_revision) = match edit {
            ConfigurationEdit::SetNodeSuspended {
                node_id,
                suspended,
                at_revision,
            } => (node_id, *suspended, *at_revision),
            ConfigurationEdit::SuspendNodeAfterMigration {
                node_id,
                at_revision,
                ..
            }
            | ConfigurationEdit::SuspendNodeWithRecovery {
                node_id,
                at_revision,
                ..
            } => (node_id, true, Some(*at_revision)),
            _ => return Ok(()),
        };
        ensure!(self.state.state().peer.is_some(), ORDERED_REQUIRED);
        let target = self
            .state
            .state()
            .nodes
            .get(node_id)
            .context("unknown suspension target")?;
        ensure!(
            origin != node_id,
            "nodes cannot suspend or resume themselves"
        );
        let observed =
            at_revision.context("suspension edit requires its observed configuration revision")?;
        if suspended {
            ensure!(
                observed == self.state.checkpoint().revision,
                "suspension review is stale; review the current cluster again"
            );
            if let Some(review) = edit.suspension_review() {
                self.state
                    .check_suspension_review(edit, self.timestamp.try_into()?)?;
                if !review.recovery.is_empty() {
                    // Use the same published/retired directory view as the operator.
                    let mut chats = BTreeMap::<String, Vec<SuspensionChat>>::new();
                    for row in self.directory(None)?.into_iter().filter(|row| !row.retired) {
                        let agent = row.agent;
                        chats
                            .entry(agent.node_id)
                            .or_default()
                            .push(SuspensionChat {
                                id: agent.id,
                                name: agent.name,
                            });
                    }
                    for entry in review.recovery {
                        let mut actual = chats.remove(&entry.web_node).unwrap_or_default();
                        actual.sort_unstable_by(|a, b| a.id.cmp(&b.id));
                        ensure!(
                            actual == entry.chats,
                            "affected chat identity or name changed; review again"
                        );
                    }
                }
            } else {
                self.state
                    .state()
                    .require_no_carrier_suspension_children(node_id)?;
            }
        }
        ensure!(
            origin_floor.max(target.transport_interval()) <= observed
                && observed <= self.state.checkpoint().revision,
            "suspension changed since this edit was requested"
        );
        ensure!(
            target.suspended != suspended,
            "node already has the requested suspension state"
        );
        if suspended && self.identity.can_administer(&self.state) {
            let required = if edit.suspension_review().is_some() {
                crate::messages::wire::WEB_SUSPENSION_REVIEW_CAPABILITY
            } else {
                crate::messages::wire::NODE_SUSPENSION_CAPABILITY
            };
            self.check_suspension_readers(node_id, required)?;
        }
        Ok(())
    }
}

pub(crate) fn invalidate_requests(db: &Connection, updates: &[SignedState]) -> Result<()> {
    for update in updates {
        for (id, member) in &update.state.nodes {
            let revision = update.state.revision;
            let carrier_suspended = member.hosted_by.as_ref().is_some_and(|host| {
                let carrier = &update.state.nodes[host];
                carrier.suspended
                    && (carrier.suspension_revision == revision
                        || member.transport_revision == revision)
            });
            if carrier_suspended || (member.suspended && member.suspension_revision == revision) {
                db.execute(
                    "UPDATE node_invite_requests
                        SET response=json_object('error','node invitation invalidated by suspension'),sent=1
                      WHERE origin=?1 OR json_extract(request,'$.target')=?1",
                    [id],
                )?;
                db.execute(
                    "INSERT OR IGNORE INTO suspended_configuration_requests(origin,id)
                    SELECT e.origin,e.id FROM configuration_edits e WHERE e.result IS NULL AND
                        (e.origin=?1 OR json_extract(CAST(e.edit AS TEXT),'$.administrator')
                         IN (SELECT id FROM agents WHERE node_id=?1))",
                    [id],
                )?;
            }
        }
    }
    Ok(())
}

pub(in crate::store) fn invalidated(db: &Connection, origin: &str, id: &str) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT 1 FROM suspended_configuration_requests WHERE origin=?1 AND id=?2")?
        .exists(params![origin, id])?)
}

pub(in crate::store) fn check_pending(db: &Connection, origin: &str, id: &str) -> Result<()> {
    ensure!(
        !invalidated(db, origin, id)?,
        "configuration origin was suspended after this request"
    );
    Ok(())
}
