//! MCP inbox, attachment retrieval and reminders.
use gent_protocol::{RelayMessage, RelayMessageKind, wake::reply_instruction};
use rmcp::model::ContentBlock;
use serde_json::Value;

use gent_protocol::{AgentOp, Request};
use std::{collections::BTreeSet, path::Path};

// The message descriptor can arrive a little before the last chunk. Retry
// only explicit readiness failures, outside the daemon transaction. In
// particular, export checks readiness before reserving a path or writing.
pub(super) async fn file(
    home: &Path,
    credential: String,
    action: AgentOp,
    remote: Option<&super::remote::Remote<'_>>,
) -> anyhow::Result<Value> {
    use std::time::Duration;
    use tokio::time::Instant;
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut delays = [250, 500, 1000].into_iter();
    loop {
        let result = gent_daemon::request(
            home,
            Request::Agent {
                credential: credential.clone(),
                action: action.clone(),
            },
        )
        .await;
        let Err(error) = &result else { return result };
        let pending = match action {
            AgentOp::FileRead { .. } | AgentOp::FileView { .. } => {
                error.to_string() == "file object incomplete"
            }
            AgentOp::FileExport { .. } => error.to_string() == "file is not ready",
            _ => false,
        };
        let Some(delay) = delays.next().map(Duration::from_millis) else {
            return result;
        };
        if !pending || Instant::now() + delay >= deadline {
            return result;
        }
        tokio::time::sleep(delay).await;
        if let Some(remote) = remote {
            remote.revalidate(&credential).await?;
        }
        if Instant::now() >= deadline {
            return result;
        }
    }
}

#[derive(serde::Deserialize)]
pub(super) struct InboxPage {
    pub messages: Value,
    pub file_checkin_ids: BTreeSet<String>,
}

pub(super) async fn inbox(
    home: &Path,
    credential: String,
    message: Option<&Value>,
) -> anyhow::Result<InboxPage> {
    let action = match message {
        Some(value) => AgentOp::InboxMessageWithHints {
            message_id: serde_json::from_value(value.clone())
                .map_err(|_| anyhow::anyhow!("invalid inbox message ID"))?,
        },
        None => AgentOp::InboxWithHints,
    };
    let request = Request::Agent {
        credential: credential.clone(),
        action,
    };
    match gent_daemon::request(home, request).await {
        Ok(page) => Ok(serde_json::from_value(page)?),
        // Older native daemons return exactly this when request decoding fails,
        // before dispatch. An ambiguous transport error must not repeat a read.
        Err(error) if message.is_none() && error.to_string() == "invalid request" => {
            let messages = gent_daemon::request(
                home,
                Request::Agent {
                    credential,
                    action: AgentOp::Inbox,
                },
            )
            .await?;
            Ok(InboxPage {
                messages,
                file_checkin_ids: BTreeSet::new(),
            })
        }
        Err(error) => Err(error),
    }
}

pub(super) fn reminders(
    operation: &str,
    result: &Value,
    file_checkin_ids: &BTreeSet<String>,
) -> Vec<ContentBlock> {
    let (messages, cancelled) = match operation {
        "inbox" => {
            let Some(messages) = result.as_array() else {
                return Vec::new();
            };
            // Only the current relay queue head and its cancellation can be visible.
            let cancelled = messages.iter().find_map(|m| {
                let relay = &m["relay"];
                (relay["kind"] == "cancel")
                    .then(|| relay["turn_id"].as_str())
                    .flatten()
            });
            (messages.as_slice(), cancelled)
        }
        "relay_next" => {
            let Some(request) = result.get("request") else {
                return Vec::new();
            };
            let cancelled = (result["cancel_requested"] == true)
                .then(|| request["relay"]["turn_id"].as_str())
                .flatten();
            (std::slice::from_ref(request), cancelled)
        }
        _ => return Vec::new(),
    };
    let mut required = Vec::new();
    let mut other = Vec::new();
    for message in messages {
        let Some(id) = message["id"].as_str() else {
            continue;
        };
        if file_checkin_ids.contains(id) {
            continue;
        }
        // Only Gent's routing metadata determines the tool and urgency.
        let Ok(relay) = serde_json::from_value::<Option<RelayMessage>>(message["relay"].clone())
        else {
            continue;
        };
        let cancel_requested = relay
            .as_ref()
            .is_some_and(|r| Some(r.turn_id.as_str()) == cancelled);
        match (reply_instruction(id, relay.as_ref(), cancel_requested), relay) {
            (Some(mut hint), Some(relay)) => {
                if operation == "inbox" && relay.kind == RelayMessageKind::Request && !cancel_requested {
                    // An acknowledged cancellation or one outside this inbox page is invisible here.
                    hint.push_str(&format!(" If cancellation is in doubt, check gent_relay_next. If this turn has cancel_requested set, handle the cancellation and call gent_relay_respond with turn_id {} and outcome cancelled instead.", relay.turn_id));
                } else if relay.kind == RelayMessageKind::Cancel {
                    hint.push_str(&format!(" Cancellation message {id}."));
                }
                required.push(ContentBlock::text(hint));
            }
            (Some(hint), None) => other.push(ContentBlock::text(hint)),
            (None, _) => other.push(ContentBlock::text(format!(
                "Gent message {id}: Present this relay response verbatim to the user with its attachments."
            ))),
        }
    }
    required.extend(other);
    required
}

#[cfg(test)]
mod tests;
