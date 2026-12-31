//! Typed human input. Only an authenticated owner can edit routing or send an answer.
//! Agent-provided controls are data. A button sends its displayed value.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const DEFAULT_PROMPT: &str = "Send substantive questions requiring the user's judgment and updates you specifically want them to see, including milestones, blockers and results. Keep routine commentary between tool calls in this chat. Use gent_user_post with a fresh request ID for each new subject and reply_to for follow-ups. Continue independent work without waiting.";

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<String>,
    #[serde(default)]
    pub multiple: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    YesNo,
    Single,
    Multiple,
    Number,
    DateTime,
    File,
    Text,
}

#[derive(Debug, Clone, Default, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Alert {
    #[default]
    Default,
    Notify,
    Quiet,
}
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Tag {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub description: String,
    pub questions: Alert,
    pub replies: Alert,
    pub updates: Alert,
}
pub fn notify<'a>(tags: impl Iterator<Item = &'a Tag>, question: bool, reply: bool) -> bool {
    let mut quiet = false;
    for tag in tags {
        match if question {
            tag.questions
        } else if reply {
            tag.replies
        } else {
            tag.updates
        } {
            Alert::Notify => return true,
            Alert::Quiet => quiet = true,
            Alert::Default => {}
        }
    }
    !quiet && (question || reply)
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Enrollment {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_tag: Option<ChatTag>,
    pub tags: Vec<String>,
    pub prompt: String,
}

impl Enrollment {
    pub fn active(&self) -> bool {
        self.chat_tag
            .as_ref()
            .map_or(!self.tags.is_empty(), |tag| !tag.disabled)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChatTag {
    pub name: String,
    pub color: String,
    #[serde(default)]
    pub disabled: bool,
}

/// Store the token without the display prefix. Accept mixed case from
/// earlier CLI clients, including the original General tag.
pub fn tag_token(raw: &str) -> Option<String> {
    let name = raw.strip_prefix('#').unwrap_or(raw);
    (!name.is_empty()
        && name.len() <= 64
        && name
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric())))
    .then(|| name.to_ascii_lowercase())
}

pub const TAG_COLORS: &[&str] = &[
    "blue", "cyan", "mint", "amber", "orange", "red", "pink", "violet", "slate",
];

/// Desktop activity filters apply before pagination. The existing thread
/// and tag list remains available to paired clients and the CLI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Activity {
    pub after: Option<i64>,
    pub chat: Option<String>,
    pub tag: Option<String>,
    pub pending: bool,
    /// Filter the question history separately from the pending-only list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handled: Option<bool>,
    /// Page non-question replies to questions independently of the question lists.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub question_replies: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub roots: bool,
    pub unread: bool,
    pub search: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerProfile {
    pub username: String,
    pub display_name: Option<String>,
    /// Base64 of the cropped, 128 by 128 RGBA pixels. No original image metadata.
    pub avatar: Option<String>,
}

pub fn valid_username(name: &str) -> bool {
    name.len() <= 40
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// Explicit feedback only. The eyes receipt is derived from the current read state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reaction {
    #[serde(rename = "👍")]
    ThumbsUp,
    #[serde(rename = "💯")]
    Hundred,
    #[serde(rename = "✅")]
    Check,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Profile,
    SetProfile {
        inbox: String,
        expected: String,
        profile: OwnerProfile,
    },
    Settings,
    /// Explicitly refresh the availability of eligible native Inbox hosts.
    RefreshHosts,
    Overview,
    Activity(Activity),
    Chat {
        chat: String,
        enrollment: Enrollment,
    },
    Tag {
        name: String,
        settings: Tag,
    },
    /// Delete only the tag reviewed by the owner, even if its name is reused.
    DeleteTag {
        name: String,
        chat: Option<String>,
        expected: String,
    },
    CatchAll {
        enabled: bool,
    },
    List {
        after: Option<i64>,
        thread: Option<String>,
        tag: Option<String>,
        #[serde(default)]
        pending: bool,
    },
    Read {
        message_id: String,
    },
    /// Save one bounded set of receipts from the same Inbox view.
    ReadMessages {
        inbox: String,
        message_ids: Vec<String>,
    },
    React {
        inbox: String,
        message_id: String,
        reaction: Option<Reaction>,
    },
    Handle {
        message_id: String,
        handled: bool,
    },
    Unread {
        message_id: String,
    },
    /// Remove just the reviewed message or copies of one room submission.
    DeleteMessages {
        inbox: String,
        message_ids: Vec<String>,
    },
    Retag {
        message_id: String,
        tags: Vec<String>,
    },
    Revision,
    /// Invalidate only messages removed since the previous local sequence.
    Deletions {
        after: i64,
    },
    Paths,
    Import {
        request_id: String,
        name: String,
        media_type: String,
    },
    /// Address one registered chat by ID, independent of Inbox enrollment.
    Direct {
        request_id: String,
        inbox: String,
        chat: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        attachments: Vec<String>,
    },
    /// Start one independent Gent exchange per member of the reviewed room.
    /// Replies always use Reply with a single parent message.
    Send {
        request_id: String,
        tag: String,
        expected: String,
        recipients: Vec<String>,
        #[serde(default)]
        text: String,
        #[serde(default)]
        attachments: Vec<String>,
    },
    Reply {
        request_id: String,
        message_id: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        answers: BTreeMap<String, Value>,
        #[serde(default)]
        files: BTreeMap<String, Vec<String>>,
        // Omit absent attachments so a pre-upgrade retry has the same fingerprint.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_notify_beats_quiet_in_both_orders() {
        let quiet = Tag {
            questions: Alert::Quiet,
            updates: Alert::Quiet,
            ..Tag::default()
        };
        let urgent = Tag {
            questions: Alert::Notify,
            updates: Alert::Notify,
            ..Tag::default()
        };
        assert!(notify([].into_iter(), true, false));
        assert!(notify([&quiet].into_iter(), false, true));
        assert!(!notify([&quiet].into_iter(), true, false));
        assert!(!notify([].into_iter(), false, false));
        for tags in [[&quiet, &urgent], [&urgent, &quiet]] {
            assert!(notify(tags.into_iter(), false, false));
            assert!(notify(tags.into_iter(), true, false));
        }
    }
}
