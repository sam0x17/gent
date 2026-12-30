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

/// Public context for the signed Desktop request. Only native review
/// exposes these details. The transfer and its destination are unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryPrompt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl EntryPrompt {
    pub fn valid(&self) -> bool {
        (self.message.is_some() || self.url.is_some())
            && self.message.as_deref().is_none_or(|text| {
                !text.trim().is_empty()
                    && text.len() <= 1024
                    && !text.chars().any(|c| {
                        (c.is_control() && c != '\n')
                            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    })
            })
            && self.url.as_deref().is_none_or(|raw| {
                raw.len() <= 4096
                    && raw
                        .bytes()
                        .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'"' | b'<' | b'>'))
                    && raw.strip_prefix("https://").is_some_and(|rest| {
                        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
                        !host.is_empty() && !host.contains('@')
                    })
                    && url::Url::parse(raw).is_ok_and(|url| {
                        url.has_host() && url.username().is_empty() && url.password().is_none()
                    })
            })
    }
}

/// Signed public metadata only. The viewer key travels separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivateKind {
    ShellInput,
    ShellOutput,
    Show,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateRoute {
    pub kind: PrivateKind,
    pub node_id: String,
    pub node_name: String,
    pub program: Option<String>,
}
impl PrivateRoute {
    pub fn viewer(&self) -> bool {
        self.kind != PrivateKind::ShellInput
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryCard {
    pub inbox: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<PrivateRoute>,
    pub ready: Ready,
    pub state: EntryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<EntryPrompt>,
}

/// Owner operations are separate from the paired web Inbox API. Only the
/// collector publishes or completes a card. The GUI submits age armor.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum EntryAction {
    View {
        id: String,
        public_key: String,
    },
    Viewer {
        ready: Ready,
    },
    DeliverView {
        ready: Ready,
        public_key: String,
        armor: String,
    },
    Publish {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route: Option<PrivateRoute>,
        ready: Ready,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<EntryPrompt>,
    },
    State {
        chat: String,
        request_id: String,
        state: EntryState,
    },
    Collect {
        ready: Ready,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pipe: bool,
    },
    Review {
        id: String,
        // Never hand a remote command's key to an older presenter that
        // would label the destination as the requesting chat's local file.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pipe: bool,
    },
    Submit {
        id: String,
        binding: String,
        armor: String,
    },
}
