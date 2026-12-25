//! Shared by the standalone Desktop presenter and native terminal helper.
use age::x25519;
use anyhow::{Context, Result};
use bech32::FromBase32;
use ring::{agreement, rand::SystemRandom};

pub(crate) fn parse_recipient(encoded: &str) -> Result<x25519::Recipient> {
    const INVALID: &str = "invalid public age X25519 recipient";
    let recipient = encoded.parse().ok().context(INVALID)?;
    // age 0.11 accepts low-order public points at parse time and panics when
    // wrapping a file key for one. ring rejects them during X25519 agreement.
    // This disposable agreement only validates the public key, before any file I/O.
    let (_, words, _) = bech32::decode(encoded).ok().context(INVALID)?;
    let public = Vec::<u8>::from_base32(&words).ok().context(INVALID)?;
    let public = agreement::UnparsedPublicKey::new(&agreement::X25519, public);
    let probe = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &SystemRandom::new())
        .map_err(|_| anyhow::anyhow!("cannot validate recipient"))?;
    agreement::agree_ephemeral(probe, &public, |_| ()).map_err(|_| anyhow::anyhow!(INVALID))?;
    Ok(recipient)
}
