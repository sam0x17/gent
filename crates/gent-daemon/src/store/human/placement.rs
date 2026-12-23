//! Hosts are the best available tier of one account's replicas. A tag never
//! owns a host. All eligible copies keep receiving records for offline use.
use super::*;
use crate::messages::wire::INBOX_CAPABILITY;

pub(super) fn rank(availability: config::Availability) -> u8 {
    match availability {
        config::Availability::Always => 0,
        config::Availability::Auto => 1,
        config::Availability::Occasional => 2,
    }
}

impl Store {
    /// A local preference edit does not change signed membership. Watch just
    /// this setting and keep the last valid value during a projection failure.
    pub(in crate::store) fn refresh_inbox_availability(&mut self) -> Result<()> {
        let Ok(modified) = std::fs::metadata(config::path(&self.home)).and_then(|m| m.modified())
        else {
            return Ok(());
        };
        if self.inbox_config_modified == Some(modified) {
            return Ok(());
        }
        let Ok(saved) = config::load_for_runtime(&self.home) else {
            return Ok(());
        };
        if saved.node.id != self.config.node.id || saved.cluster.id != self.config.cluster.id {
            return Ok(());
        }
        let availability = saved.availability()?;
        let priority = rank(availability.effective()).to_string();
        // Also bootstrap pre-existing, idle links once on upgrade. A restart
        // with the same availability must not start another round of probes.
        let tx = self.db.unchecked_transaction()?;
        if tx.execute(
            "INSERT INTO metadata(key,value) VALUES('inbox_availability',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE value<>excluded.value",
            [priority],
        )? != 0
        {
            let session = self.network_session(&tx, self.identity.state(&tx)?);
            if session.can_replicate(self.local_node_id()) {
                for (peer, _) in session.inbox_peers()? {
                    tx.execute("INSERT OR IGNORE INTO presence_requests VALUES(?1)", [peer])?;
                }
            }
        }
        tx.commit()?;
        self.config.set_availability(availability)?;
        self.inbox_config_modified = Some(modified);
        Ok(())
    }
}

impl StoreSession<'_> {
    pub(super) fn can_replicate(&self, node: &str) -> bool {
        self.state
            .state()
            .nodes
            .get(node)
            .is_some_and(|m| m.hosted_by.is_none())
            && self.authorize_registration_admin(node).is_ok()
    }

    /// Unknown availability has neutral scheduling priority, but never
    /// qualifies a peer as a host. Only its own scoped advertisement can.
    pub(super) fn inbox_peers(&self) -> Result<Vec<(String, Option<u8>)>> {
        let mut query = self.db.prepare(
            "SELECT l.peer,h.availability,l.peer_key FROM network_links l
             LEFT JOIN human_peers h ON h.peer=l.peer AND h.link=l.outgoing
             WHERE NOT EXISTS(SELECT 1 FROM current_data_link_incidents i WHERE i.peer=l.peer)
               AND NOT EXISTS(SELECT 1 FROM pending_mesh_repairs r WHERE r.peer=l.peer)
             ORDER BY coalesce(h.availability,1),l.peer",
        )?;
        let mut rows = query.query([])?;
        let mut peers = Vec::new();
        while let Some(row) = rows.next()? {
            let peer: String = row.get(0)?;
            if self.can_replicate(&peer)
                && self.state.state().nodes[&peer].signing_key.as_slice()
                    == row.get_ref(2)?.as_blob()?
            {
                peers.push((peer, row.get(1)?));
            }
        }
        Ok(peers)
    }

    pub(super) fn human_hosts(&self) -> Result<(Vec<Value>, Vec<Value>)> {
        let mut candidates = vec![(
            rank(self.config.availability()?.effective()),
            self.identity.node.id().to_owned(),
        )];
        for (peer, priority) in self.inbox_peers()? {
            if let Some(priority) = priority
                && self.wire_version(&peer)? >= INBOX_CAPABILITY
                && self.recent_round_trip(&peer)?
            {
                candidates.push((priority, peer));
            }
        }
        candidates.sort();
        let best = candidates[0].0;
        let mut hosts = Vec::new();
        let mut replicas = Vec::new();
        for (priority, node) in candidates {
            let availability = ["always", "auto", "occasional"]
                .get(priority as usize)
                .context("invalid Inbox availability")?;
            let target = if priority == best {
                &mut hosts
            } else {
                &mut replicas
            };
            target.push(
                json!({"node":node, "name":self.state.state().nodes[&node].name,
                               "availability":availability}),
            );
        }
        Ok((hosts, replicas))
    }

    /// Only an explicit owner view asks for fresh proofs. Background reads of
    /// settings, revisions and badges never generate network traffic.
    pub(super) fn refresh_human_hosts(&self) -> Result<Value> {
        let peers = self.inbox_peers()?;
        for (peer, _) in &peers {
            self.request_presence(peer)?;
        }
        let (hosts, replicas) = self.human_hosts()?;
        let checking = hosts[0]["availability"] != "always"
            && peers.iter().any(|(peer, priority)| {
                matches!(priority, None | Some(0))
                    && !hosts.iter().any(|host| host["node"] == *peer)
            });
        Ok(json!({"hosts":hosts,"replicas":replicas,"checking":checking}))
    }
}
