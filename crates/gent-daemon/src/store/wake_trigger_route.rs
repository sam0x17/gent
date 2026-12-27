//! Resolve a trigger to its native host and admit a directly authenticated
//! administrator against this host's current signed membership and directory.
use super::*;
use crate::sync::direct::wake_triggers::{Call, Pin};
use iroh::{EndpointAddr, EndpointId};
use uuid::Uuid;

impl StoreSession<'_> {
    fn trigger_pin(&self, requester: &str, node: &str, agent: Option<Uuid>) -> Result<Pin> {
        self.require_local_membership()?;
        let member = self
            .state
            .state()
            .nodes
            .get(node)
            .context("trigger node unavailable")?;
        network::active_peer(&self.state, node, &member.signing_key, self.timestamp)
            .context("trigger host must be an active native node")?;
        let chat = agent
            .map(|id| -> Result<_> {
                let reg = self.stored_registration(&id.to_string())?;
                self.verify_registration(&reg, node)?;
                ensure!(!reg.revoked, "trigger chat is no longer registered");
                Ok((id, reg.generation))
            })
            .transpose()?;
        Ok(Pin {
            checkpoint: self.state.checkpoint().state_hash,
            requester: requester.to_owned(),
            node: node.to_owned(),
            chat,
        })
    }

    fn admit_trigger_peer(&self, endpoint: EndpointId, pin: &Pin) -> Result<()> {
        let (peer, _) = self
            .endpoint_binding(endpoint, true)?
            .context("unknown trigger requester")?;
        ensure!(
            peer == pin.requester
                && matches!(self.native_target(&peer)?, Some(direct::NativeTarget::Advertised(address)) if address.id == endpoint),
            "trigger requester identity changed"
        );
        self.authorize_registration_admin(&peer)
            .context("remote trigger management requires cluster administration")?;
        ensure!(
            pin.node == self.identity.node.id()
                && self.trigger_pin(&peer, &pin.node, pin.chat.map(|c| c.0))? == *pin,
            "trigger host, membership or registration changed"
        );
        Ok(())
    }
}

impl Store {
    pub(crate) fn trigger_target(
        &self,
        credential: &str,
        node: Option<&str>,
        agent: Option<Uuid>,
    ) -> Result<Option<(Pin, EndpointAddr)>> {
        self.require_owner_credential(credential)?;
        let tx = self.db.unchecked_transaction()?;
        let mut s = self.network_session(&tx, self.identity.state(&tx)?);
        s.timestamp = requests::diagnostic_clock(&tx, now())?;
        let target = match agent {
            Some(id) => s.get_agent(&id.to_string())?.node_id,
            None => node.unwrap_or(self.identity.node.id()).to_owned(),
        };
        if target == self.identity.node.id() {
            return Ok(None);
        }
        s.authorize_registration_admin(s.identity.node.id())
            .context("remote trigger management requires cluster administration")?;
        let pin = s.trigger_pin(s.identity.node.id(), &target, agent)?;
        ensure!(
            matches!(self.direct_settings()?.direct, config::Direct::Auto),
            "remote trigger transport disabled"
        );
        let Some(direct::NativeTarget::Advertised(address)) = s.native_target(&target)? else {
            anyhow::bail!("trigger host offline or without a current direct address");
        };
        Ok(Some((pin, address)))
    }

    pub(crate) fn check_trigger_peer(&self, endpoint: EndpointId, pin: &Pin) -> Result<()> {
        ensure!(
            matches!(self.direct_settings()?.direct, config::Direct::Auto),
            "remote trigger transport disabled"
        );
        let tx = self.db.unchecked_transaction()?;
        let mut s = self.network_session(&tx, self.identity.state(&tx)?);
        s.timestamp = requests::diagnostic_clock(&tx, now())?;
        s.admit_trigger_peer(endpoint, pin)
    }

    pub(crate) fn serve_trigger(
        &self,
        endpoint: EndpointId,
        pin: &Pin,
        call: Call,
    ) -> Result<Value> {
        ensure!(
            matches!(self.direct_settings()?.direct, config::Direct::Auto),
            "remote trigger transport disabled"
        );
        let tx = self.db.unchecked_transaction()?;
        let mut s = self.network_session(&tx, self.identity.state(&tx)?);
        let mutation = !matches!(call, Call::List { .. });
        s.timestamp = if mutation {
            requests::clock(&tx, now())?
        } else {
            requests::diagnostic_clock(&tx, now())?
        };
        s.admit_trigger_peer(endpoint, pin)?;
        let value = match (call, pin.chat) {
            (Call::List { after }, None) => s.wake_triggers(after.as_deref())?,
            (
                Call::Set {
                    name,
                    prompt,
                    schedule,
                    action,
                },
                Some((id, _)),
            ) => s.set_wake_trigger(&id.to_string(), &name, &prompt, &schedule, &action)?,
            (Call::Remove { name }, Some((id, _))) => {
                s.remove_wake_trigger(&id.to_string(), &name)?
            }
            _ => anyhow::bail!("trigger operation and target do not match"),
        };
        tx.commit()?;
        if mutation {
            self.schedule_wakeup.notify_one();
            self.sync_wakeup.notify_one();
        }
        Ok(value)
    }
}
