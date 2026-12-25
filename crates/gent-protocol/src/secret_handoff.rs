//! The inline file used for an encrypted handoff in a standard Gent message.
pub const MEDIA_TYPE: &str = "application/x-gent-age";
pub const FILENAME: &str = "handoff.age";
pub const MAX_SECRET_BYTES: usize = 32 * 1024;
pub const MAX_ARMOR_BYTES: usize = crate::MAX_TEXT_BYTES;
/// A local terminal must submit within five minutes of the request UUID.
pub const ENTRY_LIFETIME_SECONDS: u64 = 300;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub chat_id: String,
    pub chat_name: String,
    pub generation: u64,
    pub node_id: String,
    pub node_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    pub cluster_id: String,
    pub request_id: String,
    pub purpose: String,
    pub recipient: Endpoint,
    pub collector: Endpoint,
    pub public_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub request_id: String,
    pub purpose: String,
    pub collector: String,
    pub recipient: String,
    pub local_generation: u64,
    pub step: Step,
}

/// Only the authenticated local runtime can publish readiness or send
/// the result of a confirmed terminal entry. No plaintext crosses RPC.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    Prepare { public_key: String },
    Inspect,
    Send { expected: Box<Ready>, armor: String },
    Accept { public_key: String },
}

pub fn valid_purpose(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.trim() == s
        && s.bytes().any(|b| b.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._/-".contains(&b))
}

/// Public, signed lifecycle of a native Gent Secrets prompt. A completed
/// request has no value, ciphertext, file path or length in Inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    Pending,
    Entering,
    Installed,
    Sent,
    Cancelled,
    Failed,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryCard {
    pub inbox: String,
    pub ready: Ready,
    pub state: EntryState,
}

/// Owner operations are separate from the paired web Inbox API. Only the
/// collector publishes or completes a card. The GUI submits age armor.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum EntryAction {
    Publish {
        ready: Ready,
    },
    State {
        chat: String,
        request_id: String,
        state: EntryState,
    },
    Collect {
        ready: Ready,
    },
    Review {
        id: String,
    },
    Submit {
        id: String,
        binding: String,
        armor: String,
    },
}
