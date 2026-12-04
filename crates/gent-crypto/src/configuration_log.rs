//! Admission to an opaque ordered log. This authenticates possession of the
//! current write capability, not node policy or encrypted state contents.
//! Endpoints must additionally verify the node signature and prior authority.
use crate::NodeIdentity;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use gent_protocol::configuration_log::{
    Commit, Head, Header, MAX_CIPHERTEXT_BYTES, Receipt, SuspensionPolicy,
};
use gent_protocol::configuration_log::{ResumeDelta, WriterCertificate, valid_id};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const ADMISSION_DOMAIN: &[u8] = b"gent/configuration-admission/v1\0";
const RECORD_DOMAIN: &[u8] = b"gent/configuration-record/v1\0";
const INTENT_DOMAIN: &[u8] = b"gent/configuration-intent/v1\0";

/// Short-lived capability, never exposed through Debug or implicit serialization.
pub struct WriteCapability(SigningKey);

impl WriteCapability {
    pub fn generate() -> Result<Self> {
        let mut seed = Zeroizing::new([0; 32]);
        getrandom::fill(seed.as_mut())?;
        Ok(Self::from_secret(&seed))
    }

    pub fn from_secret(seed: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(seed))
    }

    #[cfg(feature = "invitation")]
    pub(crate) fn certify_writer(
        &self,
        cluster: &str,
        node: &str,
        key: [u8; 32],
    ) -> Result<WriterCertificate> {
        let message = certificate_input(cluster, node, &key)?;
        Ok(WriterCertificate {
            node: node.into(),
            key,
            signature: self.0.sign(&message).to_bytes().to_vec(),
        })
    }

    /// Endpoint encrypted storage/envelopes only.
    pub fn secret(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(*self.0.as_bytes())
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    pub fn seal(&self, header: Header, ciphertext: &[u8]) -> Result<Commit> {
        self.seal_projected(header, ciphertext, None)
    }

    pub fn seal_projected(
        &self,
        header: Header,
        ciphertext: &[u8],
        suspension: Option<SuspensionPolicy>,
    ) -> Result<Commit> {
        ensure!(
            header.previous.write_key == self.public_key(),
            "wrong write capability"
        );
        ensure!(header.valid(), "invalid configuration header");
        ensure!(
            (16..=MAX_CIPHERTEXT_BYTES).contains(&ciphertext.len()),
            "invalid ciphertext size"
        );
        let mut commit = Commit {
            header,
            suspension,
            resume: None,
            writer_certificate: None,
            ciphertext: STANDARD.encode(ciphertext),
            signature: Vec::new(),
        };
        commit.signature = self.0.sign(&admission_input(&commit)?).to_bytes().to_vec();
        verify(&commit)?;
        Ok(commit)
    }
}

/// The caller persists a fresh random salt with the pending operation and
/// includes it only in endpoint-encrypted content. Reuse it for every rebase.
pub fn intent(salt: &[u8; 32], operation: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(INTENT_DOMAIN);
    hash.update(salt);
    hash.update(operation);
    hash.finalize().into()
}

fn ciphertext(commit: &Commit) -> Result<Vec<u8>> {
    ensure!(
        commit.ciphertext.len() <= MAX_CIPHERTEXT_BYTES.div_ceil(3) * 4,
        "ciphertext too large"
    );
    let bytes = STANDARD.decode(&commit.ciphertext)?;
    ensure!(
        (16..=MAX_CIPHERTEXT_BYTES).contains(&bytes.len())
            && STANDARD.encode(&bytes) == commit.ciphertext,
        "invalid ciphertext encoding"
    );
    Ok(bytes)
}

fn admission_input(commit: &Commit) -> Result<Vec<u8>> {
    ensure!(
        commit.header.review_expires_at.is_none() || commit.suspension.is_some(),
        "review deadline requires a suspension policy"
    );
    if let Some(delta) = &commit.resume {
        ensure!(
            commit.header.version == 2
                && commit.ciphertext.is_empty()
                && commit.writer_certificate.is_none()
                && commit.suspension.is_none()
                && valid_id(&delta.target)
                && delta.target != commit.header.origin
                && delta.at_revision <= commit.header.previous.sequence,
            "invalid configuration resume delta"
        );
        let mut bytes = b"gent/configuration-resume/v1\0".to_vec();
        bytes.extend(serde_jcs::to_vec(&(&commit.header, delta))?);
        return Ok(bytes);
    }
    ensure!(
        commit.header.version == 1,
        "missing configuration resume delta"
    );
    let mut input = if let Some(policy) = &commit.suspension {
        ensure!(
            policy.valid(commit.header.previous.sequence + 1),
            "invalid transport projection"
        );
        let mut input = b"gent/configuration-admission/suspension/v1\0".to_vec();
        input.extend(Sha256::digest(serde_jcs::to_vec(policy)?));
        input
    } else {
        ADMISSION_DOMAIN.to_vec()
    };
    if let Some(cert) = &commit.writer_certificate {
        ensure!(
            commit.suspension.is_some(),
            "certified writer requires transport policy"
        );
        input.extend(b"gent/configuration-certified/v1\0");
        input.extend(serde_jcs::to_vec(cert)?);
    }
    input.extend(serde_jcs::to_vec(&commit.header)?);
    input.extend(Sha256::digest(ciphertext(commit)?));
    Ok(input)
}

pub fn validate_write_key(key: &[u8; 32]) -> Result<()> {
    let key = VerifyingKey::from_bytes(key)?;
    ensure!(!key.is_weak(), "weak configuration admission key");
    Ok(())
}

/// Verify against the header's key. The service must separately compare the
/// *entire* previous head with its durable head within serialized admission.
pub fn verify(commit: &Commit) -> Result<Receipt> {
    ensure!(commit.header.valid(), "invalid configuration header");
    validate_write_key(&commit.header.next_write_key)?;
    let key = if let Some(cert) = &commit.writer_certificate {
        verify_certificate(
            cert,
            &commit.header.cluster,
            &commit.header.origin,
            &commit.header.previous.write_key,
        )?;
        cert.key
    } else if let Some(delta) = &commit.resume {
        delta.signer
    } else {
        commit.header.previous.write_key
    };
    validate_write_key(&key)?;
    let key = VerifyingKey::from_bytes(&key)?;
    key.verify_strict(
        &admission_input(commit)?,
        &Signature::from_slice(&commit.signature)?,
    )?;
    let mut hash = Sha256::new();
    hash.update(RECORD_DOMAIN);
    hash.update(serde_jcs::to_vec(commit)?);
    Ok(Receipt {
        cluster: commit.header.cluster.clone(),
        origin: commit.header.origin.clone(),
        operation: commit.header.operation.clone(),
        intent: commit.header.intent,
        head: Head {
            sequence: commit.header.previous.sequence + 1,
            digest: hash.finalize().into(),
            write_key: commit.header.next_write_key,
        },
    })
}

fn certificate_input(cluster: &str, node: &str, key: &[u8; 32]) -> Result<Vec<u8>> {
    ensure!(
        valid_id(cluster) && valid_id(node),
        "invalid writer certificate identity"
    );
    let mut bytes = b"gent/configuration-writer-certificate/v1\0".to_vec();
    bytes.extend(serde_jcs::to_vec(&(cluster, node, key))?);
    Ok(bytes)
}

pub fn verify_certificate(
    cert: &WriterCertificate,
    cluster: &str,
    node: &str,
    write_key: &[u8; 32],
) -> Result<()> {
    ensure!(cert.node == node, "wrong writer certificate subject");
    validate_write_key(write_key)?;
    let verifier = VerifyingKey::from_bytes(write_key)?;
    verifier
        .verify_strict(
            &certificate_input(cluster, node, &cert.key)?,
            &Signature::from_slice(&cert.signature)?,
        )
        .context("wrong writer certificate authority")
}

impl NodeIdentity {
    pub fn seal_certified(
        &self,
        header: Header,
        ciphertext: &[u8],
        projection: Option<SuspensionPolicy>,
        cert: WriterCertificate,
    ) -> Result<Commit> {
        ensure!(
            cert.key == self.public_key() && header.origin == self.id(),
            "wrong certified writer"
        );
        self.sign_log_commit(Commit {
            header,
            suspension: projection,
            resume: None,
            writer_certificate: Some(cert),
            ciphertext: STANDARD.encode(ciphertext),
            signature: vec![],
        })
    }

    pub(crate) fn sign_resume(
        &self,
        header: Header,
        target: &str,
        at_revision: u64,
    ) -> Result<Commit> {
        ensure!(header.origin == self.id(), "wrong resume origin");
        self.sign_log_commit(Commit {
            header,
            suspension: None,
            resume: Some(ResumeDelta {
                signer: self.public_key(),
                target: target.into(),
                at_revision,
            }),
            writer_certificate: None,
            ciphertext: String::new(),
            signature: vec![],
        })
    }

    fn sign_log_commit(&self, mut commit: Commit) -> Result<Commit> {
        ensure!(commit.header.valid(), "invalid configuration header");
        commit.signature = self.sign_configuration_record(&admission_input(&commit)?);
        verify(&commit)?;
        Ok(commit)
    }
}
