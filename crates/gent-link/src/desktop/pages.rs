//! Requests from the two native frontends travel only on the supervisor's private pipes.
mod center;
mod dashboard;

use super::login;
use crate::{config_editor, integration::discovery, managed_file::Snapshot, owner, update};
use anyhow::{Context, Result, ensure};
use gent_daemon::config::{self, Direct};
use gent_protocol::{OwnerOp, directory::Entry};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Deserialize)]
#[serde(untagged)]
enum PageRequest {
    Dashboard(dashboard::Request),
    Tray(dashboard::TrayRequest),
    Popout(dashboard::popout::Request),
    Other(Request),
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Cluster,
    Center { edit: Option<center::Edit> },
    Permissions,
    Chats,
    Settings,
    Set { key: Preference, enabled: bool },
    Edit,
    Discard,
    Save { text: String, publish: bool },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Preference {
    Babysitter,
    OrdinaryBabysitter,
    Login,
    Boot,
    Updates,
    Discovery,
    Direct,
    Udp,
    Helper,
}

fn settings(home: &Path) -> Result<Value> {
    let cfg = crate::node_home::inspect(home)?;
    let transport = cfg.transport()?;
    let mut values = json!({
        "paid": gent_daemon::entitlements::paid(home, &cfg),
        "babysitter": !home.join("babysitter-disabled").try_exists()?,
        "login": login::autostarts(home)?,
        "updates": cfg.updates()?.enabled,
        "discovery": cfg.discovery()?.enabled,
        "direct": matches!(transport.direct, Direct::Auto),
        "udp": transport.udp,
        "helper": matches!(transport.helper, Direct::Auto),
    });
    if cfg!(target_os = "macos") {
        values["boot"] = crate::service::boot::requested(home)?.into();
    }
    if let Ok(enabled) = config::ordinary_babysitter_enabled(home) {
        values["ordinary_babysitter"] = enabled.into();
    }
    Ok(values)
}

async fn set(home: &Path, key: Preference, enabled: bool) -> Result<()> {
    match key {
        Preference::Login => login::set_autostart(home, enabled),
        Preference::Boot => crate::service::boot::set(home, enabled).await,
        Preference::Updates => {
            let op = if enabled {
                update::Command::Enable
            } else {
                update::Command::Disable
            };
            update::execute(home, op).await?;
            Ok(())
        }
        Preference::OrdinaryBabysitter => config::set_ordinary_babysitter_enabled(home, enabled),
        Preference::Babysitter => {
            crate::node_home::inspect(home)?;
            let marker = Snapshot::read(&home.join("babysitter-disabled"))?;
            if enabled {
                marker.remove()
            } else {
                marker.write("disabled\n")
            }
        }
        Preference::Discovery => discovery::configure(home, enabled),
        Preference::Direct | Preference::Udp | Preference::Helper => {
            config::edit_local(home, |cfg| {
                let mut transport = cfg.transport()?;
                let mode = if enabled { Direct::Auto } else { Direct::Off };
                match key {
                    Preference::Direct => transport.direct = mode,
                    Preference::Udp => transport.udp = enabled,
                    Preference::Helper => transport.helper = mode,
                    _ => unreachable!(),
                }
                cfg.extra
                    .insert("transport".into(), toml::Value::try_from(transport)?);
                Ok(())
            })
        }
    }
}

fn chats(value: Value, members: &[Value]) -> Result<Value> {
    let local: std::collections::HashSet<_> = members
        .iter()
        .filter(|node| node["status"] == "local" || node["status"] == "hosted")
        .filter_map(|node| node["id"].as_str())
        .collect();
    let admin = super::model::can_manage_nodes(members);
    let mut entries: Vec<Entry> = serde_json::from_value(value)?;
    entries.retain(|entry| !gent_protocol::directory::service_provider(&entry.agent.provider));
    entries.sort_by_cached_key(|entry| {
        let dates = entry.message_dates;
        (
            !dates.has_gent_messages,
            std::cmp::Reverse(if dates.has_gent_messages {
                dates.last_gent_message_at
            } else {
                dates.last_native_message_at
            }),
            entry.agent.name.to_lowercase(),
            entry.agent.id.clone(),
        )
    });
    let rows: Vec<_> = entries
        .into_iter()
        .map(|entry| {
            // Incoming Gent messages and native activity can advance independently.
            // Registration and transport check-ins never make a chat active.
            let activity = entry
                .last_activity_at
                .max(entry.message_dates.last_native_message_at)
                .max(entry.message_dates.last_gent_message_at);
            let chat = entry.agent;
            let state = if chat.revoked {
                "Revoked"
            } else if entry.retired {
                "Retired"
            } else {
                "Registered"
            };
            let mut actions = Vec::new();
            if state == "Registered" {
                if entry.can_rename && entry.registration_generation.is_some() {
                    actions.push("rename_chat");
                }
                if admin
                    && entry.node_kind == Some(gent_protocol::directory::NodeKind::Native)
                    && entry.registration_generation.is_some()
                {
                    actions.push("migrate_chat");
                }
                if local.contains(chat.node_id.as_str()) || admin {
                    actions.push("unregister");
                }
            }
            json!({
                "actions":actions, "local": local.contains(chat.node_id.as_str()), "generation":entry.registration_generation,
                "rename_request":entry.rename_request,
                "last_activity_at":activity,
                "gent_volume":entry.gent_volume,
                "last_gent_message_at":entry.message_dates.last_gent_message_at,
                "has_gent_messages":entry.message_dates.has_gent_messages,
                "name": chat.name,
                "icon": entry.appearance.icon, "color": entry.appearance.color,
                "node": entry.node_name.unwrap_or(chat.node_id),
                "provider": chat.provider,
                "state": state,
                "id": chat.id,
            })
        })
        .collect();
    Ok(json!(rows))
}

#[derive(Default)]
pub(super) struct Pages {
    // A private, in-memory edit session. The snapshot detects concurrent CLI or daemon writes.
    draft: Option<(Snapshot, uuid::Uuid)>,
    dashboard: dashboard::Page,
    tray_dashboard: dashboard::Page,
}

impl Pages {
    pub(super) async fn respond(&mut self, home: &Path, line: &str) -> Value {
        use dashboard::Surface;
        let (request, surface) = match serde_json::from_str::<PageRequest>(line) {
            Ok(PageRequest::Dashboard(request)) => (request, Surface::Main),
            Ok(PageRequest::Popout(request)) => return request.respond(home).await,
            Ok(PageRequest::Tray(tray)) => tray.into_dashboard(),
            Ok(PageRequest::Other(request)) => return self.other(home, request).await,
            Err(_) => return json!({"page":"settings","error":"Invalid desktop request"}),
        };
        let (page, other, name, open_id) = match &surface {
            Surface::Main => (
                &mut self.dashboard,
                &mut self.tray_dashboard,
                "dashboard",
                None,
            ),
            Surface::Tray { open_id } => (
                &mut self.tray_dashboard,
                &mut self.dashboard,
                "tray_dashboard",
                open_id.as_deref(),
            ),
        };
        if open_id.is_some_and(|id| uuid::Uuid::parse_str(id).is_err()) {
            return json!({"page":name,"read_failed":true,"error":"Invalid tray dashboard request ID"});
        }
        let read = matches!(request, dashboard::Request::Dashboard(_));
        let visibility = matches!(
            request,
            dashboard::Request::DashboardHide { .. } | dashboard::Request::DashboardRestore { .. }
        );
        let arrangement = matches!(
            request,
            dashboard::Request::DashboardCollapse(_)
                | dashboard::Request::DashboardMove(_)
                | dashboard::Request::DashboardGrid(_)
                | dashboard::Request::DashboardGridSpan { .. }
        );
        let mut reply = page.respond(home, request, &surface).await;
        if visibility && reply.get("error").is_none() {
            // The other window must reread visibility before using cached private HTML or controls.
            *other = dashboard::Page::default();
        }
        // Arrangement edits only change presentation. Keep the other surface's
        // confirmed rows so it can render those preferences even if offline.
        if (visibility || arrangement)
            && reply.get("error").is_none()
            && reply["pro_required"] != true
        {
            reply["visibility_changed"] = true.into();
        }
        if read && reply.get("error").is_some() {
            reply["read_failed"] = true.into();
        }
        if let Some(id) = open_id {
            reply["request_id"] = id.into();
            // Even an offline open replaces the new window's entire display.
            let fields = reply.as_object_mut().unwrap();
            fields.entry("rows").or_insert_with(|| json!([]));
            fields.entry("hidden").or_insert_with(|| json!([]));
        }
        page.add_grid_if_missing(&mut reply);
        reply["page"] = name.into();
        reply
    }

    async fn other(&mut self, home: &Path, request: Request) -> Value {
        let page = match request {
            Request::Cluster => "cluster",
            Request::Center { .. } => "center",
            Request::Permissions => "permissions",
            Request::Chats => "chats",
            _ => "settings",
        };
        match self.handle(home, request).await {
            Ok(mut response) => {
                response["page"] = json!(page);
                response
            }
            Err(error) => json!({"page":page,"error":error.to_string()}),
        }
    }

    async fn handle(&mut self, home: &Path, request: Request) -> Result<Value> {
        match request {
            Request::Cluster => super::admin::cluster(home),
            Request::Center { edit } => center::preferences(home, edit),
            Request::Permissions => super::admin::permissions(home).await,
            Request::Chats => {
                let nodes = owner(home, OwnerOp::Nodes).await?;
                let members = nodes.as_array().context("invalid cluster node directory")?;
                Ok(
                    json!({"rows":chats(owner(home, OwnerOp::Agents).await?, members)?, "actions":super::admin::chat_actions()}),
                )
            }
            Request::Settings => {
                let mut reply = json!({"values":settings(home)?});
                if cfg!(target_os = "macos")
                    && let Err(error) = crate::service::boot::verify(home).await
                {
                    reply["boot_error"] = json!(error.to_string());
                }
                Ok(reply)
            }
            Request::Set { key, enabled } => {
                set(home, key, enabled).await?;
                Ok(json!({"values":settings(home)?}))
            }
            Request::Edit => {
                let file = config_editor::open(home)?;
                let response = json!({"document":file.text});
                self.draft = Some((file, uuid::Uuid::new_v4()));
                Ok(response)
            }
            Request::Discard => {
                self.draft = None;
                Ok(json!({}))
            }
            Request::Save { text, publish } => {
                let (file, id) = self
                    .draft
                    .as_mut()
                    .context("Reopen the configuration editor")?;
                let saved = config_editor::save_text(home, file, &text, || Ok(()))?;
                let changed = saved.is_some();
                if let Some(saved) = saved {
                    *file = saved;
                    *id = uuid::Uuid::new_v4();
                }
                let notice = if publish {
                    file.verify()
                        .context("Configuration changed. Reopen the editor before publishing.")?;
                    ensure!(
                        file.text.as_deref() == Some(&text),
                        "Configuration changed before publication"
                    );
                    let proposed = config_editor::parse(&text)?;
                    let result = crate::publish_config(home, &id.to_string(), proposed).await.with_context(|| {
                        format!("Saved locally. Check gent config request {id} for the publication result.")
                    })?;
                    format!(
                        "Configuration request {} · {}",
                        id,
                        result["state"].as_str().unwrap_or("submitted")
                    )
                } else if changed {
                    "Saved locally".to_owned()
                } else {
                    "No changes to save".to_owned()
                };
                self.draft = None;
                Ok(json!({"saved":true, "notice":notice, "values":settings(home)?}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recovery_settings_do_not_initialize_an_unconfigured_home() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing");
        let empty = temp.path().join("empty");
        config::private_dir(&empty).unwrap();

        for home in [&missing, &empty] {
            assert!(settings(home).is_err());
            for key in [Preference::Babysitter, Preference::OrdinaryBabysitter] {
                for enabled in [true, false] {
                    assert!(set(home, key, enabled).await.is_err());
                }
            }
        }
        assert!(!missing.exists());
        assert_eq!(std::fs::read_dir(empty).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn free_node_persists_independent_recovery_preferences() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("node");
        config::initialize(&home, "preferences").unwrap();
        let key = Preference::OrdinaryBabysitter;
        let goal = home.join("babysitter-disabled");
        let marker = home.join("babysitter-ordinary-enabled");

        let initial = settings(&home).unwrap();
        assert_eq!(initial["paid"], false);
        assert_eq!(initial["babysitter"], true);
        assert_eq!(initial["ordinary_babysitter"], false);
        assert!(!marker.exists() && !goal.exists());
        set(&home, Preference::Babysitter, false).await.unwrap();
        let disabled_goal = Snapshot::read(&goal).unwrap();
        let mut pages = Pages::default();
        let reply = pages
            .respond(
                &home,
                r#"{"op":"set","key":"ordinary_babysitter","enabled":true}"#,
            )
            .await;
        assert_eq!(reply["values"]["ordinary_babysitter"], true);
        assert_eq!(reply["values"]["babysitter"], false);
        disabled_goal.verify().unwrap();
        let ordinary = Snapshot::read(&marker).unwrap();
        ordinary.private().unwrap();
        config::set_ordinary_babysitter_enabled(&home, true).unwrap();
        set(&home, Preference::Babysitter, true).await.unwrap();
        ordinary.verify().unwrap();

        assert_eq!(settings(&home).unwrap()["ordinary_babysitter"], true);
        set(&home, key, false).await.unwrap();
        assert!(!marker.exists() && !goal.exists());
        assert_eq!(settings(&home).unwrap()["babysitter"], true);
        std::os::unix::fs::symlink(home.join("config.toml"), &marker).unwrap();
        assert!(config::ordinary_babysitter_enabled(&home).is_err());
        assert!(
            settings(&home)
                .unwrap()
                .get("ordinary_babysitter")
                .is_none()
        );
        assert_eq!(settings(&home).unwrap()["babysitter"], true);
    }

    #[tokio::test]
    async fn editor_saves_rejects_conflicts_and_retains_invalid_drafts() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("node");
        config::initialize(&home, "original").unwrap();
        let mut pages = Pages::default();
        let reply = pages.handle(&home, Request::Edit).await.unwrap();
        let original = reply["document"].as_str().unwrap();
        let changed = original.replace("original", "edited");
        assert!(
            pages
                .handle(
                    &home,
                    Request::Save {
                        text: "private-invalid{".into(),
                        publish: false
                    }
                )
                .await
                .is_err()
        );
        assert!(pages.draft.is_some());
        pages
            .handle(
                &home,
                Request::Set {
                    key: Preference::Updates,
                    enabled: false,
                },
            )
            .await
            .unwrap();
        assert!(
            pages
                .handle(
                    &home,
                    Request::Save {
                        text: changed,
                        publish: false
                    }
                )
                .await
                .is_err()
        );
        assert_eq!(config::load(&home).unwrap().cluster.name, "original");
        let reply = pages.handle(&home, Request::Edit).await.unwrap();
        let edited = reply["document"]
            .as_str()
            .unwrap()
            .replace("original", "edited");
        let saved = pages
            .handle(
                &home,
                Request::Save {
                    text: edited,
                    publish: false,
                },
            )
            .await
            .unwrap();
        assert_eq!(saved["saved"], true);
        assert_eq!(config::load(&home).unwrap().cluster.name, "edited");
        assert_eq!(saved["values"]["updates"], false);
    }

    #[test]
    fn chat_activity_combines_dates_but_excludes_contact() {
        let row = |activity: Option<i64>, gent: Option<i64>, native: Option<i64>| {
            let entries = json!([{
                "id":"chat","name":"Chat","node_id":"node","provider":"test","revoked":false,
                "last_seen":9999,"last_activity_at":activity,
                "last_gent_message_at":gent,"last_native_message_at":native,
            }]);
            chats(entries, &[]).unwrap()[0]["last_activity_at"].clone()
        };
        assert_eq!(row(None, None, None), Value::Null);
        assert_eq!(row(Some(8), None, None), 8);
        assert_eq!(row(Some(3), Some(8), Some(4)), 8);
        assert_eq!(row(Some(3), Some(4), Some(8)), 8);
    }

    #[test]
    fn chat_order_uses_the_date_for_each_group_and_keeps_unknowns_last() {
        let row = |id, name, gent: Option<i64>, native: Option<i64>| {
            json!({"id":id,"name":name,"node_id":"node","provider":"test","revoked":false,
                "last_seen":9999,"last_activity_at":9999,
                "has_gent_messages":gent.is_some(),"last_gent_message_at":gent,"last_native_message_at":native})
        };
        let mut undated_gent = row("5", "Old Gent", None, Some(900));
        undated_gent["has_gent_messages"] = true.into();
        let rows = chats(
            json!([
                undated_gent,
                row("9", "Unknown", None, None),
                row("4", "A", None, Some(400)),
                row("3", "Z", Some(30), Some(999)),
                row("2", "beta", Some(35), None),
                row("8", "Recent", None, Some(800)),
                row("1", "Beta", Some(35), Some(100)),
            ]),
            &[],
        )
        .unwrap();
        let ids: Vec<_> = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["1", "2", "3", "5", "8", "4", "9"]);
    }

    #[test]
    fn chat_actions_follow_daemon_capability_observed_generation_and_grant() {
        let mut members = vec![
            json!({"id":"native","status":"local","can_configure":false}),
            json!({"id":"web","status":"hosted"}),
            json!({"id":"remote","status":"connected"}),
        ];
        for admin in [false, true] {
            members[0]["can_configure"] = admin.into();
            for node in ["native", "web", "remote"] {
                for (permitted, generation) in [(true, Some(4)), (false, Some(4)), (true, None)] {
                    let entry = json!({"id":"agent","name":"same","node_id":node,"provider":"test","last_seen":1,
                        "node_kind":if node=="web" { "web_connector" } else { "native" },
                        "revoked":false,"can_rename":permitted,"registration_generation":generation});
                    let rows = chats(json!([entry]), &members).unwrap();
                    let actions = rows[0]["actions"].as_array().unwrap();
                    assert_eq!(
                        actions.contains(&json!("rename_chat")),
                        permitted && generation.is_some()
                    );
                    assert_eq!(
                        actions.contains(&json!("unregister")),
                        admin || node != "remote"
                    );
                    assert_eq!(
                        actions.contains(&json!("migrate_chat")),
                        admin && node != "web" && generation.is_some()
                    );
                    assert_eq!(rows[0]["local"], node != "remote");
                    assert_eq!(rows[0]["generation"], json!(generation));
                }
            }
        }
    }

    #[test]
    fn chat_inventory_filters_service_providers_not_user_aliases() {
        let row = |provider| {
            json!({"id":provider,"provider":provider,"name":"Gent Scheduler",
            "node_id":"remote","last_seen":1,"revoked":false})
        };
        let rows = chats(json!([row("scheduler"), row("codex")]), &[]).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["id"], "codex");
    }

    #[test]
    fn chat_inventory_includes_retired_chats() {
        let old = json!({"id":"c","name":"Old","node_id":"remote","provider":"codex","last_seen":1,"revoked":false,"retired":true});
        let chat = &chats(json!([old]), &[]).unwrap()[0];
        assert_eq!(chat["state"], "Retired");
        assert_eq!(chat["actions"], json!([]));
        assert_eq!(chat["node"], "remote");
    }
}
