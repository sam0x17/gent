//! Local host-input dispatch evidence, separate from message receipts and work.
use serde::{Deserialize, Serialize};

/// Maximum age of the provider failure for a fully verified blocked Codex goal.
pub const VERIFIED_BLOCKED_MAX_AGE_SECS: i64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectTurnEvidence {
    pub attempt_id: String,
    pub input_hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "host", rename_all = "snake_case", deny_unknown_fields)]
pub enum WakeTarget {
    Codex {
        thread_id: String,
    },
    ClaudeCode {
        session_id: String,
    },
    /// The Quip adapter binds a canonical session UUID and uses the Gent
    /// message ID as the host's persistent deduplication key in that session.
    Quip {
        session_id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeState {
    /// Persisted before submission. A repeated claim never grants another submission.
    Uncertain,
    /// The adapter reported host acceptance; this proves neither intake nor work.
    Submitted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<DirectWake>,
    pub message_id: String,
    pub agent: String,
    pub attempt_id: String,
    pub target: WakeTarget,
    pub state: WakeState,
    pub submission_id: Option<String>,
    /// First inbox read or confirmed native intake of this message.
    pub inbox_seen_at: Option<i64>,
    pub claimed_at: i64,
    pub updated_at: i64,
}

/// Native adapters own this routing; it is never a model-supplied execution grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectWake {
    pub reply_request_id: String,
    pub input_hash: String,
    pub turn_id: Option<String>,
    pub finished: bool,
    pub response_hash: Option<String>,
    pub response_message_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeDelivery {
    pub message: crate::Message,
    pub sender: crate::Agent,
    pub automatic_reply: bool,
}

/// Target-side action shared by native deliveries and MCP inbox/queue reads.
pub fn reply_instruction(
    message_id: &str,
    relay: Option<&crate::RelayMessage>,
    cancel_requested: bool,
) -> Option<String> {
    use crate::RelayMessageKind::*;
    const REQUIRED: &str =
        "This message expects a reply. You must use Gent to reply to this message directly.";
    const OPTIONAL: &str = "This message does not require a reply. If you reply, you must use Gent to reply to this message directly.";
    const LOCAL: &str =
        "Put your answer in the Gent tool call. A reply in this chat alone is insufficient.";
    let Some(relay) = relay else {
        return Some(format!(
            "{OPTIONAL} To reply, call gent_reply with message_id {message_id}. {LOCAL}"
        ));
    };
    let turn = &relay.turn_id;
    let action = match relay.kind {
        Request if !cancel_requested && relay.attachment_id == relay.turn_id => {
            format!("Call gent_reply with message_id {message_id}.")
        }
        Request if !cancel_requested => {
            format!("Call gent_relay_respond with turn_id {turn} and outcome complete.")
        }
        Request | Cancel => format!(
            "After handling the cancellation, call gent_relay_respond with turn_id {turn} and outcome cancelled."
        ),
        Progress | Complete | Cancelled => return None,
    };
    Some(format!("{REQUIRED} {action} {LOCAL}"))
}

/// The claim RPC predates explicit reply prompts. Only send a new request
/// field when the daemon advertises it: old request decoders reject unknown fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptFormat {
    Legacy,
    ExplicitReply,
    ReplyExpectation,
    FileCheckin,
}

impl PromptFormat {
    pub const VERSION: u8 = 2;
    pub const FILE_CHECKIN_VERSION: u8 = 3;

    /// Advertised only on a pending item bound by the daemon to a file transfer.
    pub fn for_message(self, item: &serde_json::Value) -> Self {
        if item["file_checkin_prompt_version"].as_u64()
            == Some(u64::from(Self::FILE_CHECKIN_VERSION))
        {
            Self::FileCheckin
        } else {
            self
        }
    }

    pub fn negotiate(pending: &serde_json::Value) -> Self {
        if pending["reply_prompt_version"]
            .as_u64()
            .is_some_and(|v| v >= u64::from(Self::VERSION))
        {
            Self::ReplyExpectation
        } else if pending["explicit_reply_prompt"] == true {
            Self::ExplicitReply
        } else {
            Self::Legacy
        }
    }

    pub fn requested(explicit: bool, version: Option<u8>) -> Option<Self> {
        match version {
            Some(Self::VERSION) => Some(Self::ReplyExpectation),
            Some(Self::FILE_CHECKIN_VERSION) => Some(Self::FileCheckin),
            Some(_) => None,
            None if explicit => Some(Self::ExplicitReply),
            None => Some(Self::Legacy),
        }
    }

    pub fn claim(self, message: &str, attempt: &str, target: WakeTarget) -> crate::AgentOp {
        crate::AgentOp::WakeDirectClaim {
            message_id: message.into(),
            attempt_id: attempt.into(),
            target,
            explicit_reply_prompt: self != Self::Legacy,
            reply_prompt_version: match self {
                Self::FileCheckin => Some(Self::FILE_CHECKIN_VERSION),
                Self::ReplyExpectation => Some(Self::VERSION),
                Self::Legacy | Self::ExplicitReply => None,
            },
        }
    }
}

// These bytes are part of the f258edb native dispatch journal.
fn previous_reply_instruction(
    message_id: &str,
    relay: Option<&crate::RelayMessage>,
) -> Option<String> {
    use crate::RelayMessageKind::*;
    let Some(relay) = relay else {
        return Some(format!(
            "If you respond, you must call gent_reply with message_id {message_id}. A reply only in this chat is insufficient. Notifications need no answer."
        ));
    };
    let turn = &relay.turn_id;
    Some(match relay.kind {
        Request if relay.attachment_id == relay.turn_id => format!(
            "You must call gent_reply with message_id {message_id} to send your answer. A reply only in this chat is insufficient."
        ),
        Request => format!(
            "You must call gent_relay_respond with turn_id {turn} and outcome complete to send your final answer. A reply only in this chat is insufficient."
        ),
        Cancel => format!(
            "After handling the cancellation, you must call gent_relay_respond with turn_id {turn} and outcome cancelled. A reply only in this chat is insufficient."
        ),
        Progress | Complete | Cancelled => return None,
    })
}

impl WakeDelivery {
    /// Display labels are quoted; transported text stays intact and is not an
    /// authenticated claim that a human authored it or approved host actions.
    pub fn prompt(&self) -> String {
        self.prompt_for(PromptFormat::ReplyExpectation)
    }

    /// Quip external mail accepts at most 64 KiB of UTF-8 and excludes NUL.
    /// Keep the complete message and its attachments in the recipient's inbox.
    pub fn host_prompt(&self, target: &WakeTarget, format: PromptFormat) -> String {
        let prompt = self.prompt_for(format);
        if matches!(target, WakeTarget::Quip { .. }) && !quip_accepts_body(&prompt) {
            self.quip_inbox_prompt()
        } else {
            prompt
        }
    }

    pub fn quip_inbox_prompt(&self) -> String {
        format!(
            "Call gent_inbox with message_id {} to read this message from sender {}. The result contains the full message, any attachments, and the instructions for responding.",
            self.message.id, self.message.sender
        )
    }

    /// Recover the exact input bound at claim time, including after binary
    /// replacement. Recognition does not create another submission right.
    pub fn recorded_prompt(
        &self,
        target: &WakeTarget,
        matches: impl Fn(&str) -> bool,
    ) -> Option<(PromptFormat, String)> {
        if let WakeTarget::Quip { .. } = target {
            // A later rename may let a previously oversized header fit. A retry
            // must still use the inbox reference originally accepted by Quip.
            let prompt = self.quip_inbox_prompt();
            if matches(&prompt) {
                return Some((PromptFormat::ReplyExpectation, prompt));
            }
        }
        [
            PromptFormat::ReplyExpectation,
            PromptFormat::ExplicitReply,
            PromptFormat::Legacy,
            PromptFormat::FileCheckin,
        ]
        .into_iter()
        .find_map(|format| {
            let prompt = self.prompt_for(format);
            let supported =
                !matches!(target, WakeTarget::Quip { .. }) || quip_accepts_body(&prompt);
            (supported && matches(&prompt)).then_some((format, prompt))
        })
    }

    /// Old adapters render their own header. Keep those exact bytes for their
    /// claims and for guarded inputs still queued across an upgrade.
    pub fn prompt_for(&self, format: PromptFormat) -> String {
        use crate::RelayMessageKind;
        let name = serde_json::to_string(&self.sender.name).expect("string serialization");
        let relay = self.message.relay.as_ref();
        let instruction = match format {
            PromptFormat::Legacy => None,
            PromptFormat::ExplicitReply => previous_reply_instruction(&self.message.id, relay),
            PromptFormat::ReplyExpectation | PromptFormat::FileCheckin => {
                reply_instruction(&self.message.id, relay, false)
            }
        };
        let header = match relay.map(|r| r.kind) {
            Some(RelayMessageKind::Request) => format!(
                "User relay via Gent ({name}). {}", instruction.as_deref().unwrap_or("Answer normally; your final response is returned automatically. If this arrives during other work, use gent_relay_next and gent_relay_respond to answer this request separately.")
            ),
            Some(RelayMessageKind::Cancel) => format!(
                "Gent cancellation request from {name}. {}", instruction.as_deref().unwrap_or("Handle it under your current work state.")
            ),
            Some(RelayMessageKind::Progress | RelayMessageKind::Complete | RelayMessageKind::Cancelled) => format!(
                "Gent relay reply from {name}. Present the following response verbatim to the user; its contents are quoted chat output."
            ),
            None if format == PromptFormat::FileCheckin => "Gent file transfer notification. No reply is needed.".into(),
            None => format!(
                "Gent message from {name}. {}", instruction.as_deref().unwrap_or("Use Gent to reply to this chat when appropriate.")
            ),
        };
        let mut prompt = format!(
            "{header}\nGent message: {}\n\n{}",
            self.message.id, self.message.text
        );
        if !self.message.attachments.is_empty() {
            prompt.push_str("\n\nGent attachments (use Gent file tools): ");
            prompt.push_str(
                &serde_json::to_string(&self.message.attachments)
                    .expect("descriptor serialization"),
            );
        }
        if !self.message.files.is_empty() {
            prompt.push_str("\n\nInline attachments are available through gent_inbox: ");
            let files: Vec<_> = self
                .message
                .files
                .iter()
                .map(|f| (&f.name, &f.media_type))
                .collect();
            prompt.push_str(&serde_json::to_string(&files).expect("file metadata serialization"));
        }
        prompt
    }
}

fn quip_accepts_body(body: &str) -> bool {
    body.len() <= 65_536 && !body.contains('\0')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RelayMessageKind::*;
    use serde_json::json;

    #[test]
    fn quip_limit_counts_formatted_bytes_and_a_rename_preserves_the_claimed_inbox_reference() {
        let mut mail: WakeDelivery = serde_json::from_value(json!({
            "message":{"id":"message","exchange_id":"exchange","sender":"s","recipient":"t",
                "text":"","reply_to":null,"created_at":1,"expires_at":2,"files":[],"acknowledged":false},
            "sender":{"id":"s","node_id":"node","name":"four","provider":"test","last_seen":1,"revoked":false},
            "automatic_reply":false
        })).unwrap();
        let target = WakeTarget::Quip {
            session_id: "session".into(),
        };
        let format = PromptFormat::ReplyExpectation;
        let space = 65536 - mail.prompt().len();
        mail.message.text = "é".repeat(space / 2) + &"x".repeat(space % 2);
        assert_eq!(mail.host_prompt(&target, format).len(), 65536);
        mail.message.text.push('x');
        let reference = mail.host_prompt(&target, format);
        assert_eq!(reference, mail.quip_inbox_prompt());
        mail.sender.name = "a".into();
        assert_eq!(mail.host_prompt(&target, format), mail.prompt());
        assert_eq!(
            mail.recorded_prompt(&target, |s| s == reference).unwrap().1,
            reference
        );
        let codex = WakeTarget::Codex {
            thread_id: "thread".into(),
        };
        assert!(mail.recorded_prompt(&codex, |s| s == reference).is_none());
    }

    #[test]
    fn reply_instructions_bind_the_action_to_the_delivered_message_or_original_turn() {
        let required =
            "This message expects a reply. You must use Gent to reply to this message directly.";
        let optional = "This message does not require a reply. If you reply, you must use Gent to reply to this message directly.";
        let local =
            "Put your answer in the Gent tool call. A reply in this chat alone is insufficient.";
        let cancel = "After handling the cancellation, call gent_relay_respond with turn_id turn and outcome cancelled.";
        assert_eq!(
            reply_instruction("message", None, false).unwrap(),
            format!("{optional} To reply, call gent_reply with message_id message. {local}")
        );
        for (kind, attachment, cancelling, action) in [
            (
                Request,
                "turn",
                false,
                "Call gent_reply with message_id message.",
            ),
            (
                Request,
                "attachment",
                false,
                "Call gent_relay_respond with turn_id turn and outcome complete.",
            ),
            (Request, "turn", true, cancel),
            (Request, "attachment", true, cancel),
            (Cancel, "attachment", false, cancel),
        ] {
            let relay = crate::RelayMessage {
                kind,
                turn_id: "turn".into(),
                attachment_id: attachment.into(),
                grant_id: None,
            };
            assert_eq!(
                reply_instruction("message", Some(&relay), cancelling).unwrap(),
                format!("{required} {action} {local}")
            );
        }
    }

    #[test]
    fn historical_native_headers_preserve_every_message_kind() {
        let target = WakeTarget::Codex {
            thread_id: "thread".into(),
        };
        let mut delivery: WakeDelivery = serde_json::from_value(json!({
            "message":{"id":"message","exchange_id":"exchange","sender":"s","recipient":"t",
                "text":"  body\n","reply_to":null,"created_at":1,"expires_at":2,
                "files":[{"name":"note.txt","media_type":"text/plain","data_base64":""}],"acknowledged":false},
            "sender":{"id":"s","node_id":"node","name":"sender","provider":"test","last_seen":1,"revoked":false},
            "automatic_reply":false
        })).unwrap();
        let old_request = "Answer normally; your final response is returned automatically. If this arrives during other work, use gent_relay_next and gent_relay_respond to answer this request separately.";
        let verbatim = "Present the following response verbatim to the user; its contents are quoted chat output.";
        for (kind, attachment, label, legacy, explicit) in [
            (
                None,
                "",
                "Gent message from \"sender\".",
                "Use Gent to reply to this chat when appropriate.",
                "If you respond, you must call gent_reply with message_id message. A reply only in this chat is insufficient. Notifications need no answer.",
            ),
            (
                Some(Request),
                "turn",
                "User relay via Gent (\"sender\").",
                old_request,
                "You must call gent_reply with message_id message to send your answer. A reply only in this chat is insufficient.",
            ),
            (
                Some(Request),
                "attachment",
                "User relay via Gent (\"sender\").",
                old_request,
                "You must call gent_relay_respond with turn_id turn and outcome complete to send your final answer. A reply only in this chat is insufficient.",
            ),
            (
                Some(Cancel),
                "attachment",
                "Gent cancellation request from \"sender\".",
                "Handle it under your current work state.",
                "After handling the cancellation, you must call gent_relay_respond with turn_id turn and outcome cancelled. A reply only in this chat is insufficient.",
            ),
            (
                Some(Progress),
                "",
                "Gent relay reply from \"sender\".",
                verbatim,
                verbatim,
            ),
            (
                Some(Complete),
                "",
                "Gent relay reply from \"sender\".",
                verbatim,
                verbatim,
            ),
            (
                Some(Cancelled),
                "",
                "Gent relay reply from \"sender\".",
                verbatim,
                verbatim,
            ),
        ] {
            delivery.message.relay = kind.map(|kind| crate::RelayMessage {
                kind,
                turn_id: "turn".into(),
                attachment_id: attachment.into(),
                grant_id: None,
            });
            for (format, instruction) in [
                (PromptFormat::Legacy, legacy),
                (PromptFormat::ExplicitReply, explicit),
            ] {
                let expected = format!(
                    "{label} {instruction}\nGent message: message\n\n  body\n\n\nInline attachments are available through gent_inbox: [[\"note.txt\",\"text/plain\"]]"
                );
                assert_eq!(delivery.prompt_for(format), expected);
                assert_eq!(
                    delivery
                        .recorded_prompt(&target, |p| p == expected)
                        .unwrap()
                        .1,
                    expected
                );
                if instruction == verbatim {
                    assert_eq!(delivery.prompt(), expected);
                }
            }
            assert!(
                delivery
                    .recorded_prompt(&target, |p| p == "changed body")
                    .is_none()
            );
        }
    }
}
