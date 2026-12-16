//! Remote-only tool schema and conversation selection. Explicit handles never
//! substitute for required host metadata unless the owner selected that mode.
use crate::gateway::{Permit, Registry, registry::Conversation};
use rmcp::{ErrorData, RoleServer, model::Tool, service::RequestContext};
use serde_json::json;
use std::sync::Arc;

pub(super) struct Remote<'a> {
    pub registry: &'a Registry,
    pub permit: Permit,
    pub conversation: Conversation,
}

impl Remote<'_> {
    pub(super) async fn revalidate(&self, credential: &str) -> anyhow::Result<()> {
        let current = self
            .registry
            .credential_remote(self.permit.clone(), self.conversation.clone())
            .await?;
        anyhow::ensure!(
            current == credential,
            "conversation authorization changed while waiting"
        );
        Ok(())
    }
}

pub(super) fn permit(
    context: &RequestContext<RoleServer>,
) -> Result<crate::gateway::Permit, ErrorData> {
    context
        .extensions
        .get::<axum::http::request::Parts>()
        .and_then(|parts| parts.extensions.get::<crate::gateway::Permit>())
        .cloned()
        .ok_or_else(|| ErrorData::invalid_request("gateway authentication required", None))
}

pub(super) fn add_tools(tools: &mut Vec<Tool>) {
    for tool in tools.iter_mut() {
        Arc::make_mut(&mut tool.input_schema)["properties"]
            .as_object_mut().expect("tool properties")
            .insert("conversation".into(), json!({
                "type":"string", "maxLength":72,
                "description":"The handle returned by gent_conversation_open in THIS chat, when this connector uses explicit conversations. Keep it for all follow-ups."
            }));
    }
    tools.push(serde_json::from_value(json!({
        "name":"gent_conversation_open",
        "description":"Open a separate remote connector identity only if this route is intended and no handle is retained here. For new native work prefer the local Gent server with gent_file_paths. If missing on desktop, check gent setup and reconnect the chat. Keep the returned handle and supply it on subsequent Gent calls. This allocates an identity only; it sends no message. Never open again to retry uncertain work or copy another chat's handle.",
        "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
        "annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false}
    })).expect("conversation tool schema"));
}

pub(super) fn describe(tools: &mut Vec<Tool>, handles: bool) {
    if handles {
        for tool in tools {
            if tool.name == "gent_conversation_open" {
                continue;
            }
            Arc::make_mut(&mut tool.input_schema)
                .entry("required")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .expect("required properties")
                .push(json!("conversation"));
        }
    } else {
        tools.retain(|tool| tool.name != "gent_conversation_open");
        for tool in tools {
            Arc::make_mut(&mut tool.input_schema)["properties"]
                .as_object_mut()
                .expect("tool properties")
                .remove("conversation");
        }
    }
}
