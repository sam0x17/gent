//! The native presenter reviews destination-owned requests. Notifications
//! only point to Permissions. Only an explicit decision changes authority.
use super::notification_delivery::Destination;
use crate::{owner, tunnel::manage};
use anyhow::{Context, Result, ensure};
use gent_daemon::{config, tunnel::Action};
use gent_protocol::{
    OwnerOp,
    directory::{Entry, service_provider},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    TunnelPermissions {
        node: Option<Uuid>,
        action: Action,
        notify: Option<bool>,
    },
}

fn watching(home: &Path) -> Result<BTreeSet<Uuid>> {
    let path = home.join("tunnel-alerts.json");
    if !path.try_exists()? {
        return Ok(BTreeSet::new());
    }
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

impl Request {
    pub(super) async fn respond(self, home: &Path) -> Value {
        let mut reply = json!({"page":"tunnel_permissions"});
        if let Err(error) = self.handle(home, &mut reply).await {
            reply["error"] = json!(error.to_string());
        }
        reply
    }

    async fn handle(self, home: &Path, reply: &mut Value) -> Result<()> {
        let Self::TunnelPermissions {
            node,
            action,
            notify,
        } = self;
        let mut watched = watching(home)?;
        if let (Some(id), Some(false)) = (node, notify) {
            watched.remove(&id);
            config::write_private(
                &home.join("tunnel-alerts.json"),
                &serde_json::to_vec(&watched)?,
            )?;
        }
        reply["selected"] = json!(node);
        reply["watching"] = json!(node.is_some_and(|id| watched.contains(&id)));
        // Revocation must not wait for a directory refresh.
        let result = manage(home, node.map(|n| n.to_string()), action).await;
        let members = owner(home, OwnerOp::Nodes).await?;
        let nodes=members.as_array().context("missing node directory")?.iter()
            .filter(|n|n["hosted_by"].is_null() && n["status"]!="hosted")
            .map(|n|json!({"id":n["id"],"name":n["name"],"local":n["status"]=="local","admin":n["can_configure"]==true || n["is_owner"]==true}))
            .collect::<Vec<_>>();
        reply["nodes"] = json!(nodes);
        let mut view = result?;
        if let Some(id) = node {
            ensure!(
                view["node"] == id.to_string(),
                "unexpected tunnel destination"
            );
            view["local"] = false.into();
            if notify == Some(true) {
                ensure!(watched.len() < 16, "too many watched tunnel destinations");
                watched.insert(id);
                config::write_private(
                    &home.join("tunnel-alerts.json"),
                    &serde_json::to_vec(&watched)?,
                )?;
                reply["watching"] = true.into();
            }
        }
        reply["view"] = view;
        let entries: Vec<Entry> = serde_json::from_value(owner(home, OwnerOp::Agents).await?)?;
        reply["chats"] = json!(
            entries
                .into_iter()
                .filter(|e| !e.retired && !e.agent.revoked && !service_provider(&e.agent.provider))
                .map(|e| json!({"id":e.agent.id,"name":e.agent.name,"node":e.agent.node_id}))
                .collect::<Vec<_>>()
        );
        Ok(())
    }
}

pub(super) async fn watch(home: &Path, destination: &Destination) {
    let mut seen = BTreeSet::new();
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut round = 0;
    loop {
        tick.tick().await;
        if !home.join("daemon.sock").exists() {
            continue;
        }
        let mut targets = vec![None];
        if round % 4 == 0 {
            targets.extend(
                watching(home)
                    .unwrap_or_default()
                    .into_iter()
                    .take(16)
                    .map(|n| Some(n.to_string())),
            );
        }
        round = (round + 1) % 4;
        use futures_util::{StreamExt, stream};
        let mut checks = stream::iter(targets)
            .map(|node| manage(home, node, Action::Inspect {}))
            .buffer_unordered(3);
        while let Some(result) = checks.next().await {
            let Ok(view) = result else { continue };
            for row in view["requests"].as_array().into_iter().flatten() {
                let Ok(id) = serde_json::from_value::<Uuid>(row["id"].clone()) else {
                    continue;
                };
                if seen.contains(&id) {
                    continue;
                }
                let body = if crate::human::client::previews(home, None).unwrap_or(false) {
                    let name: String = row["name"]
                        .as_str()
                        .unwrap_or("A chat")
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(64)
                        .collect();
                    format!("{name} wants terminal access. Review in Permissions → Gent Tunnel.")
                } else {
                    "A chat wants terminal access. Review in Permissions → Gent Tunnel.".into()
                };
                if destination
                    .display(id, "Gent Tunnel request", body)
                    .await
                    .is_ok()
                {
                    if seen.len() >= 2048 {
                        seen.pop_first();
                    }
                    seen.insert(id);
                }
            }
        }
    }
}
