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
