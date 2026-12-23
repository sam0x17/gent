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
    pub tags: Vec<String>,
    pub prompt: String,
}

/// Desktop activity filters apply before pagination. The existing thread
/// and tag list remains available to paired clients and the CLI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Activity {
    pub after: Option<i64>,
    pub chat: Option<String>,
    pub tag: Option<String>,
    pub pending: bool,
    pub unread: bool,
    pub search: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Settings,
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
    Retag {
        message_id: String,
        tags: Vec<String>,
    },
    Revision,
    Paths,
    Import {
        request_id: String,
        name: String,
        media_type: String,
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
