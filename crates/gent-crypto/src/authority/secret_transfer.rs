//! Bind each half of a native secret transfer to its hosting node.
//! An ordinary message, including one with the same file name, is not
//! evidence that a trusted helper generated a key or confirmed a send.
use super::*;
use gent_protocol::secret_handoff::{MAX_ARMOR_BYTES, Ready};

const DOMAIN: &[u8] = b"gent/secret-transfer/v1\0";
const LIMIT: usize = MAX_ARMOR_BYTES + 8192;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packet {
    pub ready: Ready,
    pub armor: Option<String>,
}

impl Packet {
    fn signer(&self) -> &str {
        if self.armor.is_some() {
            &self.ready.collector.node_id
        } else {
            &self.ready.recipient.node_id
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    packet: Packet,
    signature: Vec<u8>,
}

impl NodeIdentity {
    pub fn sign_secret_transfer(&self, packet: Packet) -> Result<Vec<u8>> {
        ensure!(packet.signer() == self.id(), "wrong secret transfer origin");
        let signature = self
            .key
            .sign(&signing_input(DOMAIN, &packet, LIMIT)?)
            .to_bytes()
            .to_vec();
        encode(&Signed { packet, signature }, LIMIT)
    }
}

pub fn verify_packet(bytes: &[u8], state: &VerifiedState) -> Result<Packet> {
    let signed: Signed = decode(bytes, LIMIT)?;
    let node = state
        .state()
        .nodes
        .get(signed.packet.signer())
        .context("unknown secret transfer origin")?;
    verify(
        &node.signing_key,
        DOMAIN,
        &signed.packet,
        &signed.signature,
        LIMIT,
    )?;
    Ok(signed.packet)
}

// Inbox can be replicated by a third administrator. Only the native
// collector may vouch for this particular prompt and its destination.
use gent_protocol::secret_handoff::EntryCard;
const CARD_DOMAIN: &[u8] = b"gent/secret-entry-card/v1\0";
const CARD_LIMIT: usize = 8192;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedCard {
    card: EntryCard,
    signature: Vec<u8>,
}

impl NodeIdentity {
    pub fn sign_entry_card(&self, card: EntryCard) -> Result<Vec<u8>> {
        ensure!(
            card.ready.collector.node_id == self.id(),
            "wrong prompt origin"
        );
        let signature = self
            .key
            .sign(&signing_input(CARD_DOMAIN, &card, CARD_LIMIT)?)
            .to_bytes()
            .to_vec();
        encode(&SignedCard { card, signature }, CARD_LIMIT)
    }
}

pub fn verify_entry_card(bytes: &[u8], state: &VerifiedState) -> Result<EntryCard> {
    let signed: SignedCard = decode(bytes, CARD_LIMIT)?;
    let node = state
        .state()
        .nodes
        .get(&signed.card.ready.collector.node_id)
        .context("unknown prompt origin")?;
    verify(
        &node.signing_key,
        CARD_DOMAIN,
        &signed.card,
        &signed.signature,
        CARD_LIMIT,
    )?;
    Ok(signed.card)
}

// Inbox administrators can forward another node's records. Keep the collector's
// attestation independent of the forwarding peer and of ordinary read markers.
// The ID binds the exact signed Sent card, including both registrations.
const RECEIPT_DOMAIN: &[u8] = b"gent/secret-message-receipt/v1\0";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageReceipt {
    pub collector: String,
    pub acknowledged: bool,
    signature: Vec<u8>,
}

impl NodeIdentity {
    pub fn sign_secret_receipt(&self, id: &str, acknowledged: bool) -> Result<MessageReceipt> {
        let input = signing_input(RECEIPT_DOMAIN, &(self.id(), id, acknowledged), 256)?;
        Ok(MessageReceipt {
            collector: self.id().to_owned(),
            acknowledged,
            signature: self.key.sign(&input).to_bytes().to_vec(),
        })
    }
}

impl MessageReceipt {
    pub fn verify(&self, id: &str, state: &VerifiedState) -> Result<()> {
        let node = state
            .state()
            .nodes
            .get(&self.collector)
            .context("unknown receipt issuer")?;
        verify(
            &node.signing_key,
            RECEIPT_DOMAIN,
            &(&self.collector, id, self.acknowledged),
            &self.signature,
            256,
        )
    }
}
