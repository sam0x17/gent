//! Resolve transport participants from verified authority and local durable routes.
use super::*;
use crate::sync::{Stream, admission::Scope};

impl Store {
    pub(crate) fn watch_revision(&self) -> Result<u64> {
        Ok(self.transport_scope(&[])?.revision)
    }

    pub(crate) fn transport_scope(&self, peers: &[String]) -> Result<Scope> {
        self.data_scope_at(peers, now())
    }

    // The local operation uses the persisted request clock. A wall-clock rollback
    // must not invalidate the same signed checkpoint that transaction will use.
    pub(crate) fn local_data_scope(&self, peers: &[String]) -> Result<Scope> {
        self.data_scope_at(peers, requests::diagnostic_clock(&self.db, now())?)
    }

    fn data_scope_at(&self, peers: &[String], timestamp: i64) -> Result<Scope> {
        let state = self.identity.state(&self.db)?;
        state.authorize_node(
            self.local_node_id(),
            &self.identity.node.public_key(),
            timestamp as u64,
        )?;

        let service = self
            .transport_relay
            .as_ref()
            .is_some_and(crate::sync::Relay::service);
        if !service {
            ensure!(
                state.state().peer.is_none(),
                "migrated cluster requires a node-bound service relay for data admission"
            );
            if self.transport_relay.is_none()
                && let Some((settings, home)) = self.relay_settings()
            {
                let token = zeroize::Zeroizing::new(config::read_relay_credential(
                    &home.join(settings.credential_file),
                )?);
                ensure!(
                    gent_protocol::service::transport_created_at(&token).is_none(),
                    "service data admission offline"
                );
            }
        }
        let me = self.local_node_id();
        ensure!(state.may_exchange_data(me), "node messaging is suspended");
        let mut participants = BTreeSet::new();
        for peer in peers {
            ensure!(
                state.data_revision_floor(peer).is_some(),
                "transport participant unavailable"
            );
            for id in [peer.as_str(), state.transport_host(peer)?] {
                if id != me {
                    participants.insert(id.to_owned());
                }
            }
        }
        Scope::new(state.checkpoint().revision, participants)
    }

    pub(crate) fn stream_scope(&self, stream: &Stream) -> Result<Scope> {
        if stream.configuration {
            // Legacy configuration receipts may repair an expired local checkpoint.
            let grant: Vec<u8> = self.db.query_row(
                "SELECT grant FROM configuration_streams WHERE group_id=?1",
                [&stream.group],
                |r| r.get(0),
            )?;
            let grant = gent_crypto::SignedConfigurationGrant::decode(&grant)?.grant;
            let peer = if stream.outgoing {
                grant.reader
            } else {
                grant.writer
            };
            ensure!(
                peer != self.local_node_id(),
                "invalid configuration stream direction"
            );
            return Scope::new(
                self.identity.state(&self.db)?.checkpoint().revision,
                BTreeSet::from([peer]),
            );
        }
        let peer = self.data_peer(&self.db, &stream.group, stream.outgoing)?;
        self.transport_scope(&[peer])
    }

    pub(crate) fn sweep_scope(&self, streams: &[Stream]) -> Result<Scope> {
        let peers = streams
            .iter()
            .map(|stream| self.data_peer(&self.db, &stream.group, false))
            .collect::<Result<Vec<_>>>()?;
        self.transport_scope(&peers)
    }

    pub(crate) fn mesh_outgoing_peer(&self, group: &[u8]) -> Result<String> {
        Ok(self.db.query_row(
            "SELECT peer FROM mesh_direct_outbox WHERE id=?1",
            [group],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn board_participants(
        &self,
        probes: &[gent_protocol::dashboard::HtmlProbe],
    ) -> Result<Vec<String>> {
        let mut query = self
            .db
            .prepare_cached("SELECT node_id FROM agents WHERE id=?1")?;
        Ok(probes
            .iter()
            .map(|probe| query.query_row([probe.agent.to_string()], |r| r.get(0)))
            .collect::<rusqlite::Result<_>>()?)
    }
}
