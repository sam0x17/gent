//! Signed chat transport delegation preserves logical node and key identities.
use super::*;

impl ClusterState {
    pub(super) fn transport_host(&self, node: &str) -> Result<&str> {
        let (node, member) = self.nodes.get_key_value(node).context("node unavailable")?;
        let Some(parent) = &member.hosted_by else {
            return Ok(node);
        };
        ensure!(parent != node, "node cannot host itself");
        let (parent, host) = self
            .nodes
            .get_key_value(parent)
            .context("hosting parent unavailable")?;
        ensure!(host.hosted_by.is_none(), "hosting parent must be native");
        Ok(parent)
    }

    fn move_revision(&self, node: &str, parent: Option<&str>, revision: u64) -> Result<u64> {
        let member = self.nodes.get(node).context("node unavailable")?;
        let old_host = &self.nodes[self.transport_host(node)?];
        let into_history = parent
            .and_then(|id| self.nodes.get(id))
            .is_some_and(|n| n.suspension_revision > 0);
        Ok(
            if member.hosted_by.as_deref() != parent
                && (old_host.suspension_revision > 0 || into_history)
            {
                revision
            } else {
                member.transport_revision
            },
        )
    }

    pub(super) fn require_no_hosted_children(&self, node: &str) -> Result<()> {
        ensure!(
            !self
                .nodes
                .values()
                .any(|member| member.hosted_by.as_deref() == Some(node)),
            "remove hosted children before removing or replacing their parent"
        );
        Ok(())
    }

    pub(super) fn data_revision_floor(&self, node: &str) -> Option<u64> {
        let member = self.nodes.get(node)?;
        let host = self.nodes.get(self.transport_host(node).ok()?)?;
        (!member.suspended && !host.suspended)
            .then_some(member.transport_interval().max(host.transport_interval()))
    }

    pub(super) fn active_member_key(&self, node: &str) -> Option<PublicKey> {
        self.data_revision_floor(node)?;
        Some(self.nodes[node].signing_key)
    }
}

pub(super) fn verify_step(previous: &ClusterState, next: &ClusterState) -> Result<()> {
    for (id, member) in &previous.nodes {
        if let Some(replacement) = next.nodes.get(id) {
            ensure!(
                replacement.transport_revision
                    == previous.move_revision(
                        id,
                        replacement.hosted_by.as_deref(),
                        next.revision
                    )?,
                "node transport suspension history mismatch"
            );
            ensure!(
                member.hosted_by.is_none() || replacement.hosted_by.is_some(),
                "a hosted node cannot become a native node"
            );
        }
    }
    Ok(())
}

impl VerifiedState {
    /// Resolve a live logical node to its native transport host. This does not
    /// check freshness or authenticate the host's key.
    pub fn transport_host(&self, node: &str) -> Result<&str> {
        self.state().transport_host(node)
    }

    /// Earliest authority revision usable for application data in this active
    /// interval. Both the logical identity and its current carrier must be active.
    pub fn data_revision_floor(&self, node: &str) -> Option<u64> {
        self.state().data_revision_floor(node)
    }

    pub fn may_exchange_data(&self, node: &str) -> bool {
        self.data_revision_floor(node).is_some()
    }

    /// Check only the signed transport mapping. The caller must first use
    /// authorize_node on this same verified state to authenticate the carrier's
    /// exact node key and check freshness at the current wall-clock time.
    /// Hosting permits chat transport only, never configuration operations,
    /// and does not replace per-chat permission checks.
    pub fn authorize_chat_carrier(
        &self,
        logical_node: &str,
        authenticated_node: &str,
    ) -> Result<()> {
        ensure!(
            self.transport_host(logical_node)? == authenticated_node,
            "unauthorized chat carrier"
        );
        Ok(())
    }

    /// Assign a native parent using existing configuration signing authority.
    /// Repeating the same mapping is allowed and changes no configuration grants.
    pub fn host_node(
        &self,
        owner: &(impl peer::ConfigurationSigner + ?Sized),
        node_id: &str,
        parent: &str,
        now: u64,
    ) -> Result<SignedState> {
        self.require_fresh(now)?;
        self.revise(owner, now, |state| {
            let floor = self
                .state()
                .move_revision(node_id, Some(parent), state.revision)?;
            let member = state.nodes.get_mut(node_id).context("node unavailable")?;
            if member.transport_revision != floor {
                state.suspension_generation = state.revision;
            }
            member.transport_revision = floor;
            member.hosted_by = Some(parent.into());
            // Validate every relationship: hosting a node that already hosts
            // children would otherwise introduce a chain indirectly.
            for node in state.nodes.keys() {
                state.transport_host(node)?;
            }
            Ok(())
        })
    }
}
