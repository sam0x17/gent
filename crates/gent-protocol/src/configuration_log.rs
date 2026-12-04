//! Public ordering metadata. Configuration, node permissions, and encryption
//! keys belong only inside `ciphertext`, never in this protocol's headers.
use serde::{Deserialize, Serialize};

pub const MAX_SEQUENCE: u64 = (1 << 53) - 1;
pub const MAX_REVIEW_SECONDS: u64 = 60;
pub const MAX_CIPHERTEXT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_COMMIT_BYTES: usize = MAX_CIPHERTEXT_BYTES * 4 / 3 + 320 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Head {
    pub sequence: u64,
    pub digest: [u8; 32],
    /// An ephemeral admission key, rotated on every commit. Its private part
    /// is distributed inside encrypted envelopes to authorized nodes only.
    pub write_key: [u8; 32],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub version: u8,
    pub cluster: String,
    pub origin: String,
    pub operation: String,
    /// A salted commitment to the requested operation; never a bare hash of
    /// guessable private configuration. Stable across conflict rebases.
    pub intent: [u8; 32],
    pub previous: Head,
    pub next_write_key: [u8; 32],
    /// Last instant at which the ordering service may admit a reviewed web handoff.
    /// Previous commits omit this field and retain their original signatures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_expires_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Commit {
    pub header: Header,
    /// Omitted until the first suspension. Older ordering services reject this
    /// field, so they cannot acknowledge a policy they do not enforce.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspension: Option<SuspensionPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeDelta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writer_certificate: Option<WriterCertificate>,
    /// Canonical standard base64, bounded before parsing at ingress.
    pub ciphertext: String,
    pub signature: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResumeDelta {
    pub target: String,
    pub at_revision: u64,
    pub signer: [u8; 32],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WriterCertificate {
    pub node: String,
    pub key: [u8; 32],
    pub signature: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub cluster: String,
    pub origin: String,
    pub operation: String,
    pub intent: [u8; 32],
    pub head: Head,
}

/// Only opaque identities and their effective transport eligibility are public.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SuspensionPolicy {
    pub generation: u64,
    pub members: std::collections::BTreeMap<String, TransportMember>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TransportMember {
    pub key: [u8; 32],
    pub suspended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub revision: u64,
}

impl SuspensionPolicy {
    pub fn valid(&self, sequence: u64) -> bool {
        (1..=sequence).contains(&self.generation)
            && (1..=1024).contains(&self.members.len())
            && self.members.iter().all(|(id, m)| {
                valid_id(id)
                    && m.key != [0; 32]
                    && m.revision <= self.generation
                    && (!m.suspended || m.revision > 0)
                    && m.host.as_ref().is_none_or(|host| {
                        host != id && self.members.get(host).is_some_and(|h| h.host.is_none())
                    })
            })
    }

    pub fn active(&self, node: &str) -> bool {
        self.members.get(node).is_some_and(|m| {
            !m.suspended
                && m.host
                    .as_ref()
                    .is_none_or(|h| self.members.get(h).is_some_and(|host| !host.suspended))
        })
    }
}

/// Provisioned once through the account control plane. A service bootstrap is
/// not endpoint trust: clients independently pin and verify the encrypted
/// migration from their existing authority checkpoint.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Bootstrap {
    pub cluster: String,
    pub head: Head,
}

pub fn valid_id(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| !id.is_nil() && id.to_string() == value)
}

impl Head {
    pub fn valid(&self) -> bool {
        self.sequence <= MAX_SEQUENCE && self.digest != [0; 32] && self.write_key != [0; 32]
    }
}

impl Header {
    /// Checked on first admission. Recorded decisions remain readable after the deadline.
    pub fn review_current(&self, now: u64) -> bool {
        self.review_expires_at
            .is_none_or(|at| now < at && at <= now.saturating_add(MAX_REVIEW_SECONDS))
    }

    pub fn valid(&self) -> bool {
        matches!(self.version, 1 | 2)
            && valid_id(&self.cluster)
            && valid_id(&self.origin)
            && valid_id(&self.operation)
            && self.intent != [0; 32]
            && self.previous.valid()
            && self.previous.sequence < MAX_SEQUENCE
            && self
                .review_expires_at
                .is_none_or(|at| self.version == 1 && (1..=MAX_SEQUENCE).contains(&at))
            && self.next_write_key != [0; 32]
            && (self.next_write_key == self.previous.write_key) == (self.version == 2)
    }
}
