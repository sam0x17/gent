//! Trigger management for a single enrolled native node, via the owner API.
use crate::{integration::Host, owner};
use anyhow::{Context, Result, ensure};
use gent_protocol::{
    OwnerOp,
    directory::Entry,
    wake_schedule::{Action, Schedule},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Triggers {
        node: Option<String>,
    },
    SetWakeTrigger {
        node: String,
        agent: String,
        name: String,
        prompt: String,
        schedule: Schedule,
        action: Action,
    },
    RemoveWakeTrigger {
        node: String,
        agent: String,
        name: String,
    },
}

#[derive(Deserialize)]
struct Listing {
    jobs: Vec<Value>,
    next: Option<String>,
}

fn service_provider(provider: &str) -> bool {
    matches!(provider, "desktop" | "scheduler")
}

fn fresh_provider(provider: &str) -> bool {
    [Host::Codex, Host::ClaudeCode]
        .iter()
        .any(|host| host.name() == provider)
}

impl Request {
    pub(super) async fn respond(self, home: &Path) -> Value {
        let mut reply = json!({"page":"triggers"});
        if let Err(error) = self.handle(home, &mut reply).await {
            reply["error"] = error.to_string().into();
        }
        reply
    }

    async fn handle(self, home: &Path, reply: &mut Value) -> Result<()> {
        let directory = owner(home, OwnerOp::Nodes).await?;
        let machines: Vec<_> = directory
            .as_array()
            .context("Invalid machine directory")?
            .iter()
            .filter(|n| n["hosted_by"].is_null() && n["status"] != "hosted")
            .map(|n| json!({"id":n["id"], "name":n["name"], "status":n["status"]}))
            .collect();
        let local = machines
            .iter()
            .find(|n| n["status"] == "local")
            .and_then(|n| n["id"].as_str())
            .context("Enroll this machine to manage triggers.")?;
        let selected = match &self {
            Self::Triggers { node } => node.as_deref().unwrap_or(local),
            Self::SetWakeTrigger { node, .. } | Self::RemoveWakeTrigger { node, .. } => node,
        };
        reply["machines"] = json!(machines);
        reply["node"] = json!(selected);
        ensure!(
            machines.iter().any(|n| n["id"] == selected),
            "The selected machine is no longer enrolled."
        );
        let node = (selected != local).then(|| selected.to_owned());
        let entries: Vec<Entry> = serde_json::from_value(owner(home, OwnerOp::Agents).await?)?;
        let mut chats: Vec<_> = entries
            .into_iter()
            .filter(|e| e.agent.node_id == selected && !e.retired && !e.agent.revoked)
            .map(|e| e.agent)
            .collect();
        chats.sort_by_cached_key(|a| (a.name.to_lowercase(), a.id.clone()));
        if let Self::SetWakeTrigger { agent, .. } | Self::RemoveWakeTrigger { agent, .. } = &self {
            let chat = chats
                .iter()
                .find(|c| &c.id == agent)
                .context("That chat is no longer registered on the selected machine.")?;
            if let Self::SetWakeTrigger { action, .. } = &self {
                ensure!(
                    !service_provider(&chat.provider),
                    "Choose a chat to own this trigger."
                );
                ensure!(
                    !matches!(action, Action::NewChat { .. }) || fresh_provider(&chat.provider),
                    "Fresh chats require a Codex or Claude Code registration."
                );
            }
        }
        let mutation = match self {
            Self::SetWakeTrigger {
                agent,
                name,
                prompt,
                schedule,
                action,
                ..
            } => Some(
                owner(
                    home,
                    OwnerOp::SetWakeTrigger {
                        agent,
                        name,
                        prompt,
                        schedule,
                        action,
                    },
                )
                .await
                .map(|_| "Trigger saved."),
            ),
            Self::RemoveWakeTrigger { agent, name, .. } => Some(
                owner(home, OwnerOp::RemoveWakeTrigger { agent, name })
                    .await
                    .map(|v| {
                        if v["removed"] == false {
                            "Trigger was already absent."
                        } else {
                            "Trigger removed."
                        }
                    }),
            ),
            Self::Triggers { .. } => None,
        };
        if let Some(result) = mutation {
            match result {
                Ok(message) => reply["notice"] = message.into(),
                Err(error) => reply["operation_error"] = error.to_string().into(),
            }
        }
        let mut jobs = Vec::new();
        let mut seen = HashSet::new();
        let mut after = None;
        loop {
            let listing: Listing = serde_json::from_value(
                owner(
                    home,
                    OwnerOp::WakeTriggers {
                        node: node.clone(),
                        after,
                    },
                )
                .await?,
            )?;
            jobs.extend(listing.jobs);
            let Some(cursor) = listing.next else { break };
            ensure!(
                !cursor.is_empty() && seen.insert(cursor.clone()),
                "The machine returned a repeated or empty trigger cursor."
            );
            after = Some(cursor);
        }
        reply["chats"] = chats
            .into_iter()
            .filter(|c| !service_provider(&c.provider))
            .map(|c| {
                json!({"id":c.id, "name":c.name, "provider":c.provider,
                    "supports_new_chat":fresh_provider(&c.provider)})
            })
            .collect();
        reply["jobs"] = json!(jobs);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
