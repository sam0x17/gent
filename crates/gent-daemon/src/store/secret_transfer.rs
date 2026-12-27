//! Two ordinary, permission-checked messages, one in each direction.
//! Gent message IDs are scoped by sender. The same UUIDv7 therefore binds
//! exactly one readiness notice and one sealed response across both nodes.
use super::*;
use crate::messages::message_id;
use gent_crypto::secret_transfer::{Packet, verify_packet};
use gent_protocol::secret_handoff::{
    ENTRY_LIFETIME_SECONDS, Endpoint, Ready, Step, Transfer, valid_purpose,
};

const MIME: &str = "application/x-gent-secret-transfer";
const PART: &str = "transfer.gent";

impl StoreSession<'_> {
    pub(super) fn secret_endpoint(&self, agent: &Agent) -> Result<Endpoint> {
        let node = self
            .state
            .state()
            .nodes
            .get(&agent.node_id)
            .context(UNAVAILABLE)?;
        ensure!(
            !agent.revoked
                && node.hosted_by.is_none()
                && self.state.may_exchange_data(&agent.node_id),
            UNAVAILABLE
        );
        Ok(Endpoint {
            chat_id: agent.id.clone(),
            chat_name: agent.name.clone(),
            node_id: agent.node_id.clone(),
            node_name: node.name.clone(),
            generation: self.registration_generation(agent)?,
        })
    }

    fn transfer_packet(&self, sender: &Agent, recipient: &Agent, id: &str) -> Result<Packet> {
        let m = self.message(&message_id(&sender.id, id)?)?;
        ensure!(
            m.sender == sender.id
                && m.recipient == recipient.id
                && self.deliverable(&m)?
                && !self.message_rejected(&m.id)?,
            UNAVAILABLE
        );
        self.signed_transfer(&m)
    }

    // Also used to match a historical receipt after expiry or rejection.
    // That path must never authorize acceptance or return a value to a caller.
    pub(super) fn signed_transfer(&self, m: &Message) -> Result<Packet> {
        ensure!(
            m.relay.is_none() && m.reply_to.is_none() && m.attachments.is_empty(),
            UNAVAILABLE
        );
        let [part] = m.files.as_slice() else {
            anyhow::bail!(UNAVAILABLE)
        };
        ensure!(
            part.name == PART && part.media_type == MIME && part.data_base64.len() <= 100_000,
            UNAVAILABLE
        );
        verify_packet(&STANDARD.decode(&part.data_base64)?, &self.state)
            .map_err(|_| anyhow::anyhow!("unverified secret transfer"))
    }

    fn send_transfer_packet(
        &mut self,
        sender: &Agent,
        recipient: &Agent,
        packet: Packet,
    ) -> Result<Value> {
        let id = packet.ready.request_id.clone();
        let purpose = &packet.ready.purpose;
        let text = if packet.armor.is_none() {
            format!(
                "Gent Secrets ready for {purpose}. Request ID {id}. Only with direct user authorization, use gent_secret_request with this request_id, purpose and recipient {}. Never ask for the value in chat.",
                sender.id
            )
        } else {
            format!(
                "Gent Secrets encrypted delivery for {purpose}. Use gent_secret_accept with request_id {id} for the prepared transfer. A receipt does not establish application success."
            )
        };
        let part = FilePart {
            name: PART.into(),
            media_type: MIME.into(),
            data_base64: STANDARD.encode(self.identity.node.sign_secret_transfer(packet)?),
        };
        self.send(
            sender,
            &recipient.id,
            &id,
            text,
            vec![part],
            SendContext::default(),
        )
    }

    pub(super) fn secret_transfer(&mut self, t: Transfer) -> Result<Value> {
        let issued = requests::issued(&t.request_id).context(UNAVAILABLE)?;
        requests::admit(&t.request_id, self.timestamp)?;
        ensure!(
            self.timestamp < issued + ENTRY_LIFETIME_SECONDS as i64,
            "secret transfer expired"
        );
        ensure!(
            valid_purpose(&t.purpose) && t.collector != t.recipient,
            "invalid secret transfer"
        );
        let collector = self.get_agent(&t.collector)?;
        let recipient = self.get_agent(&t.recipient)?;
        let policy = &self.config.policy;
        ensure!(
            policy.can_open(&collector, &recipient)
                && policy.can_open(&recipient, &collector)
                && policy.visible(&collector, &recipient)
                && policy.visible(&recipient, &collector)
                && self
                    .chat_floor(&collector.node_id, &recipient.node_id)
                    .is_some(),
            UNAVAILABLE
        );
        let mut ready = Ready {
            cluster_id: self.config.cluster.id.clone(),
            request_id: t.request_id.clone(),
            purpose: t.purpose,
            collector: self.secret_endpoint(&collector)?,
            recipient: self.secret_endpoint(&recipient)?,
            public_key: String::new(),
        };
        let local = match t.step {
            Step::Prepare { .. } | Step::Accept { .. } => &ready.recipient,
            Step::Inspect | Step::Send { .. } => &ready.collector,
        };
        ensure!(
            local.node_id == self.identity.node.id() && local.generation == t.local_generation,
            UNAVAILABLE
        );
        if let Step::Prepare { public_key } = t.step {
            ensure!(
                public_key.len() <= 128 && public_key.parse::<age::x25519::Recipient>().is_ok(),
                "invalid receiver"
            );
            ready.public_key = public_key;
            return self.send_transfer_packet(
                &recipient,
                &collector,
                Packet { ready, armor: None },
            );
        }
        let offer = self
            .transfer_packet(&recipient, &collector, &t.request_id)
            .context("no verified readiness for this pair and request ID")?;
        ready.public_key.clone_from(&offer.ready.public_key);
        ensure!(
            offer.armor.is_none() && ready == offer.ready,
            "secret transfer details changed"
        );
        match t.step {
            Step::Prepare { .. } => unreachable!(),
            Step::Inspect => {
                // A restored profile can have lost its local helper receipt.
                // Never ask for another value against an already-used ID.
                ensure!(
                    !self
                        .db
                        .prepare_cached("SELECT 1 FROM messages WHERE sender=?1 AND request_id=?2")?
                        .exists(params![collector.id, t.request_id])?,
                    "transfer already submitted"
                );
                Ok(serde_json::to_value(ready)?)
            }
            Step::Send { expected, armor } => {
                ensure!(*expected == ready, "secret transfer changed during entry");
                secret_handoff::file_part(&armor)?;
                self.send_transfer_packet(
                    &collector,
                    &recipient,
                    Packet {
                        ready,
                        armor: Some(armor),
                    },
                )
            }
            Step::Accept { public_key } => {
                ensure!(ready.public_key == public_key, "wrong secret receiver");
                let response = self
                    .transfer_packet(&collector, &recipient, &t.request_id)
                    .context("no verified delivery for this prepared transfer")?;
                ensure!(response.ready == ready, UNAVAILABLE);
                let armor = response.armor.context(UNAVAILABLE)?;
                secret_handoff::file_part(&armor)?;
                Ok(json!({"armor":armor, "message_id":message_id(&collector.id,&t.request_id)?}))
            }
        }
    }
}
