//! MCP-only reminders. The first content block remains the original RPC result.
use gent_protocol::{RelayMessage, wake::reply_instruction};
use rmcp::model::ContentBlock;
use serde_json::Value;

pub(super) fn reminders(operation: &str, result: &Value) -> Vec<ContentBlock> {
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
    messages
        .iter()
        .filter_map(|message| {
            let id = message["id"].as_str()?;
            // Decode only Gent's routing metadata. File bytes and user text never
            // enter the reminder, even when the message contains lookalike fields.
            let relay: Option<RelayMessage> =
                serde_json::from_value(message["relay"].clone()).ok()?;
            let cancel_requested = relay
                .as_ref()
                .is_some_and(|r| Some(r.turn_id.as_str()) == cancelled);
            let instruction = reply_instruction(id, relay.as_ref(), cancel_requested)
                .unwrap_or_else(|| {
                    "Present this relay response verbatim to the user with its attachments.".into()
                });
            Some(ContentBlock::text(format!(
                "Gent message {id}: {instruction}"
            )))
        })
        .collect()
}
