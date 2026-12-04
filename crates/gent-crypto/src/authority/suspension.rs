//! Review requirements for issuing new suspensions. Existing signed history
//! has independent verification, including after a reviewed deadline expires.
use super::*;

impl ClusterState {
    pub fn check_carrier_assignment(&self, node: &str, parent: &str) -> Result<()> {
        ensure!(
            self.nodes.get(node).and_then(|n| n.hosted_by.as_deref()) == Some(parent)
                || self
                    .nodes
                    .get(parent)
                    .is_some_and(|n| n.hosted_by.is_none() && !n.suspended),
            "new hosting parent must be an active native carrier"
        );
        Ok(())
    }

    pub fn require_no_carrier_suspension_children(&self, node: &str) -> Result<()> {
        ensure!(
            !self
                .nodes
                .values()
                .any(|member| member.hosted_by.as_deref() == Some(node)),
            "hosted web nodes remain on carrier; migrate them or explicitly confirm the recovery list"
        );
        Ok(())
    }
}

impl VerifiedState {
    pub fn check_suspension_review(
        &self,
        edit: &gent_protocol::ConfigurationEdit,
        now: u64,
    ) -> Result<()> {
        let r = edit
            .suspension_review()
            .context("missing prepared suspension review")?;
        let node = r.node;
        let recovery = r.recovery;
        ensure!(
            r.moved.len().saturating_add(recovery.len()) <= self.state().nodes.len(),
            "more reviewed web nodes than enrolled members"
        );
        ensure!(
            r.at_revision == self.checkpoint().revision,
            "suspension review is stale; review the current cluster again"
        );
        ensure!(
            r.expires_at
                .checked_sub(now)
                .is_some_and(|ttl| (1..=gent_protocol::SUSPENSION_REVIEW_SECONDS).contains(&ttl)),
            "suspension review expired or outside its validity window; review again"
        );
        let member = self
            .state()
            .nodes
            .get(node)
            .context("unknown suspension target")?;
        ensure!(
            member.hosted_by.is_none() && !member.suspended,
            "prepared suspension requires an active native carrier"
        );
        match edit {
            gent_protocol::ConfigurationEdit::SuspendNodeWithRecovery { .. } => ensure!(
                !recovery.is_empty(),
                "recovery approval needs affected web nodes"
            ),
            _ => ensure!(
                !r.moved.is_empty(),
                "migration review needs moved web nodes"
            ),
        }
        ensure!(
            r.moved.windows(2).all(|w| w[0].web_node < w[1].web_node),
            "duplicate or unsorted moved web nodes"
        );
        for entry in r.moved {
            ensure!(
                entry.carrier != node
                    && self.may_exchange_data(&entry.web_node)
                    && self.state().nodes[&entry.web_node].hosted_by.as_ref()
                        == Some(&entry.carrier),
                "migrated web carrier changed"
            );
            ensure!(
                (1..(1 << 53)).contains(&entry.epoch)
                    && (1..(1 << 53)).contains(&entry.generation)
                    && entry.expires_at >= r.expires_at,
                "invalid or expired carrier readiness"
            );
            ensure!(
                !recovery
                    .iter()
                    .any(|failed| failed.web_node == entry.web_node),
                "web node both migrated and awaiting recovery"
            );
        }
        ensure!(
            recovery.windows(2).all(|w| w[0].web_node < w[1].web_node),
            "duplicate or unsorted recovery web nodes"
        );
        for entry in recovery {
            ensure!(
                self.state()
                    .nodes
                    .get(&entry.web_node)
                    .and_then(|web| web.hosted_by.as_ref())
                    == Some(&entry.carrier),
                "reviewed web carrier changed"
            );
            ensure!(
                !entry.reason.is_empty()
                    && entry.reason.len() <= 64
                    && entry
                        .reason
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "invalid web recovery reason"
            );
            ensure!(
                entry.chats.windows(2).all(|w| w[0].id < w[1].id),
                "duplicate or unsorted recovery chats"
            );
            for chat in &entry.chats {
                id(&chat.id)?;
                label(&chat.name)?;
            }
        }
        for (child, member) in &self.state().nodes {
            if member.hosted_by.as_deref() == Some(node) {
                ensure!(
                    recovery
                        .binary_search_by(|entry| entry.web_node.cmp(child))
                        .is_ok(),
                    "hosted web recovery set changed; review every affected connector"
                );
            }
        }
        Ok(())
    }

    // Evaluate only while signing a new transition. Existing signed history and
    // bootstrap/checkpoint replay cannot depend on today's directory or clock.
    pub(super) fn check_new_carrier_suspensions(
        &self,
        next: &ClusterState,
        edit: Option<&gent_protocol::ConfigurationEdit>,
    ) -> Result<()> {
        if let Some(edit) = edit {
            self.check_suspension_review(edit, next.issued_at)?;
            let r = edit
                .suspension_review()
                .context("missing prepared suspension review")?;
            // Pin every reviewed route, identity and other suspension bit through
            // signing, including callers which construct the next state directly.
            let mut expected_nodes = self.state().nodes.clone();
            let target = expected_nodes
                .get_mut(r.node)
                .context("unknown suspension target")?;
            target.suspended = true;
            target.suspension_revision = next.revision;
            ensure!(
                expected_nodes == next.nodes,
                "suspension differs from approved membership"
            );
        } else {
            for (node, member) in &next.nodes {
                if let Some(parent) = member.hosted_by.as_deref()
                    && self
                        .state()
                        .nodes
                        .get(node)
                        .and_then(|n| n.hosted_by.as_deref())
                        != Some(parent)
                {
                    self.state().check_carrier_assignment(node, parent)?;
                    ensure!(
                        next.nodes.get(parent).is_some_and(|n| !n.suspended),
                        "new hosting parent is suspended"
                    );
                }
                if member.suspended && self.state().nodes.get(node).is_some_and(|n| !n.suspended) {
                    self.state().require_no_carrier_suspension_children(node)?;
                    next.require_no_carrier_suspension_children(node)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
