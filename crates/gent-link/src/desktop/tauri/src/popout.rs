//! Independent native viewers. A shell capability, publisher and outstanding
//! supervisor requests belong to one window lifetime.
use crate::{
    board::Boards,
    dashboard_fullscreen, protocol,
    shell::{Page, Shell},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Manager, WebviewWindow};
use uuid::Uuid;

const TITLE: &str = "Gent Dashboard";
const PREFIX: &str = "board-";

pub(super) fn is_window(label: &str) -> bool {
    label.starts_with(PREFIX)
}

fn canonical(value: &str) -> Option<Uuid> {
    let id = Uuid::parse_str(value).ok()?;
    (!id.is_nil() && id.to_string() == value).then_some(id)
}

fn label(id: Uuid) -> String {
    format!("{PREFIX}{id}")
}

#[derive(Clone, Copy)]
enum Action {
    Read,
    Refresh(Uuid, u64),
    Click,
}

struct Entry {
    page: Arc<Page>,
    grid: bool,
    revisions: HashMap<Uuid, u64>,
    pending: HashMap<Uuid, (u64, Action)>,
    sequence: u64,
    applied: u64,
}

impl Entry {
    fn new(grid: bool) -> Self {
        Self {
            page: Arc::new(Page::new(if grid { "grid.html" } else { "popout.html" })),
            grid,
            revisions: HashMap::new(),
            pending: HashMap::new(),
            sequence: 0,
            applied: 0,
        }
    }

    fn request(&mut self, agent: Uuid, value: &Value) -> Result<(Uuid, Value), &'static str> {
        let viewer = agent.to_string();
        let id = Uuid::new_v4();
        let mut request = json!({"agent":viewer,"request_id":id.to_string()});
        let action = match value["op"].as_str() {
            Some("dashboard") => {
                request["op"] = if self.grid {
                    "popout_grid"
                } else {
                    "popout_dashboard"
                }
                .into();
                Action::Read
            }
            Some(op @ ("dashboard_refresh" | "dashboard_click")) => {
                let rev = value["revision"]
                    .as_u64()
                    .ok_or("Missing dashboard revision")?;
                let target = value["agent"]
                    .as_str()
                    .and_then(canonical)
                    .ok_or("Invalid dashboard target")?;
                if self.revisions.get(&target) != Some(&rev) {
                    return Err("Dashboard changed; reload before using its controls");
                }
                if self.grid {
                    request["target"] = target.to_string().into();
                }
                request["revision"] = rev.into();
                if op == "dashboard_refresh" {
                    request["op"] = "popout_dashboard_refresh".into();
                    Action::Refresh(target, rev)
                } else {
                    let widget = value["widget"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 64)
                        .ok_or("Invalid dashboard action")?;
                    request["op"] = "popout_dashboard_click".into();
                    request["widget"] = widget.into();
                    Action::Click
                }
            }
            _ => return Err("Unknown board window request"),
        };
        if self.pending.len() >= 32 {
            return Err("Dashboard requests are busy");
        }
        self.sequence += 1;
        self.pending.insert(id, (self.sequence, action));
        Ok((id, request))
    }

    // A grid gets only the rows the supervisor selected from its saved profile.
    // Reject an incomplete envelope before authorizing any individual controls.
    fn accept_rows(&mut self, viewer: Uuid, value: &Value) -> bool {
        let Some(rows) = value["rows"].as_array() else {
            return false;
        };
        if self.grid {
            if !value["grid_name"].is_string() || rows.len() > 128 {
                return false;
            }
        } else if rows.len() != 1 || rows[0]["agent"] != viewer.to_string() {
            return false;
        }
        let mut current = HashMap::new();
        for row in rows {
            let (Some(id), Some(rev)) = (
                row["agent"].as_str().and_then(canonical),
                row["revision"].as_u64(),
            ) else {
                return false;
            };
            if !row["board"]["title"].is_string() || current.insert(id, rev).is_some() {
                return false;
            }
        }
        self.revisions = current;
        true
    }

    fn reply(&mut self, agent: Uuid, id: Uuid, value: &Value) -> Option<Value> {
        let (seq, action) = self.pending.remove(&id)?;
        if seq < self.applied {
            // Settle the renderer's outstanding control/read without restoring
            // a superseded document or changing the newer refresh state.
            return Some(match action {
                Action::Read => json!({"unchanged":true}),
                Action::Refresh(target, _) => json!({"refresh_agent":target.to_string()}),
                Action::Click => json!({}),
            });
        }
        let mut reply = json!({});
        // Never pass the supervisor envelope, gallery metadata or additional
        // rows to a webview. Incomplete reads also drop the previous document.
        let denied = value["pro_required"] == true
            || value["stale"] == true
            || value["read_failed"] == true
            || !value["error"].is_null();
        if denied || value.get("rows").is_some() || matches!(action, Action::Read) {
            self.applied = seq;
            self.revisions.clear();
            if !denied && self.accept_rows(agent, value) {
                reply["rows"] = value["rows"].clone();
                if self.grid {
                    for key in ["grid_name", "grid_columns", "grid_rows"] {
                        reply[key] = value[key].clone();
                    }
                }
            } else {
                reply = json!({"rows":[],"error":"Dashboard unavailable."});
                if value["pro_required"] == true {
                    reply["pro_required"] = true.into();
                }
                if denied {
                    reply["read_failed"] = true.into();
                }
            }
        }
        match action {
            Action::Refresh(target, revision) => {
                reply["refresh_agent"] = target.to_string().into();
                reply["refresh_revision"] = revision.into();
                reply["refresh_pending"] = (value["refresh_pending"] == true).into();
            }
            Action::Click if !denied && value["notice"].is_string() => {
                reply["notice"] = "Action sent to chat.".into();
            }
            _ => {}
        }
        Some(reply)
    }
}

#[derive(Default)]
pub(super) struct Windows(Mutex<HashMap<Uuid, Entry>>);
impl Windows {
    pub(super) fn page(&self, label: &str) -> Option<Arc<Page>> {
        let id = canonical(label.strip_prefix(PREFIX)?)?;
        Some(self.0.lock().expect("board windows").get(&id)?.page.clone())
    }
    pub(super) fn may_prepare(&self, label: &str, page: &Arc<Page>) -> bool {
        let Some(agent) = label.strip_prefix(PREFIX).and_then(canonical) else {
            return false;
        };
        self.0
            .lock()
            .expect("board windows")
            .get(&agent)
            .is_some_and(|entry| Arc::ptr_eq(&entry.page, page) && !entry.revisions.is_empty())
    }
}

pub(super) fn open(
    source: &WebviewWindow,
    agent: &str,
    fullscreen: bool,
    grid: bool,
    display: Option<usize>,
) -> Result<(), &'static str> {
    let agent = canonical(agent).ok_or("Invalid dashboard publisher")?;
    let app = source.app_handle();
    let shell = app.state::<Shell>();
    let target = display
        .map(|i| crate::displays::target(source, i))
        .transpose()?;
    let label = label(agent);
    let window = if let Some(window) = app.get_webview_window(&label) {
        if shell
            .popouts
            .0
            .lock()
            .expect("board windows")
            .get(&agent)
            .is_none_or(|entry| entry.grid != grid)
        {
            return Err("Dashboard window changed");
        }
        window
    } else {
        shell
            .popouts
            .0
            .lock()
            .expect("board windows")
            .insert(agent, Entry::new(grid));
        match crate::build_window(app, &label) {
            Ok(window) => window,
            Err(_) => {
                closed(app, &label);
                return Err("Could not create dashboard window");
            }
        }
    };
    if source.label() == crate::shell::TRAY {
        crate::popup::dismiss(app);
    }
    #[cfg(target_os = "macos")]
    let _ = app.show();
    if let Some(target) = target {
        dashboard_fullscreen::set(&window, false).map_err(|_| "Could not leave fullscreen")?;
        crate::displays::place(&window, target)?;
    }
    window
        .unminimize()
        .and_then(|()| window.show())
        .and_then(|()| window.set_focus())
        .map_err(|_| "Could not show dashboard window")?;
    dashboard_fullscreen::set(&window, fullscreen)
        .map_err(|_| "Could not change dashboard fullscreen")
}

pub(super) fn closed(app: &AppHandle, label: &str) {
    if let Some(id) = label.strip_prefix(PREFIX).and_then(canonical) {
        app.state::<Shell>()
            .popouts
            .0
            .lock()
            .expect("board windows")
            .remove(&id);
        app.state::<Boards>().clear(label);
        app.state::<dashboard_fullscreen::Fullscreen>()
            .forget(label);
    }
}

pub(super) fn send(window: &WebviewWindow, value: Value) -> Result<(), &'static str> {
    if value["op"] == "close_dashboard_window" {
        return window
            .close()
            .map_err(|_| "Could not close dashboard window");
    }
    let agent = window
        .label()
        .strip_prefix(PREFIX)
        .and_then(canonical)
        .ok_or("Unknown dashboard window")?;
    let (id, request) = window
        .state::<Shell>()
        .popouts
        .0
        .lock()
        .expect("board windows")
        .get_mut(&agent)
        .ok_or("Dashboard window closed")?
        .request(agent, &value)?;
    let timeout = json!({"agent":agent.to_string(),"request_id":id.to_string(),"read_failed":true});
    if let Err(e) = protocol::send(request) {
        receive(window.app_handle(), &timeout);
        return Err(e);
    }
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || receive(&handle, &timeout));
    });
    Ok(())
}

pub(super) fn receive(app: &AppHandle, value: &Value) {
    let Some(agent) = value["agent"].as_str().and_then(canonical) else {
        return;
    };
    let Some(id) = value["request_id"].as_str().and_then(canonical) else {
        return;
    };
    let shell = app.state::<Shell>();
    let reply = shell
        .popouts
        .0
        .lock()
        .expect("board windows")
        .get_mut(&agent)
        .and_then(|entry| entry.reply(agent, id, value));
    if let Some(reply) = reply
        && let Some(window) = app.get_webview_window(&label(agent))
    {
        if let Some(rows) = reply["rows"].as_array() {
            let title = if let Some(name) = reply["grid_name"].as_str() {
                format!("{name} — Gent Grid")
            } else {
                rows.first()
                    .and_then(|r| r["board"]["title"].as_str())
                    .map(|title| format!("{title} — {TITLE}"))
                    .unwrap_or_else(|| TITLE.into())
            };
            let _ = window.set_title(&title);
            if rows.is_empty() {
                app.state::<Boards>().clear(window.label());
            }
        }
        shell.deliver(&window, reply);
    }
}

pub(super) fn gallery_changed(app: &AppHandle, value: &Value) {
    let denied =
        value["pro_required"] == true || value["stale"] == true || value["read_failed"] == true;
    let rows = value["rows"].as_array();
    if !denied
        && rows.is_none()
        && value["visibility_changed"] != true
        && value["grids_saved"] != true
    {
        return;
    }
    let shell = app.state::<Shell>();
    let mut changed = Vec::new();
    {
        let mut entries = shell.popouts.0.lock().expect("board windows");
        for (id, entry) in entries.iter_mut() {
            if value["grids_saved"] == true && !entry.grid {
                continue;
            }
            if !denied && let Some(rows) = rows {
                let current = |agent: &Uuid| {
                    rows.iter()
                        .find(|r| r["agent"] == agent.to_string())
                        .and_then(|r| r["revision"].as_u64())
                };
                if !entry.revisions.is_empty()
                    && entry
                        .revisions
                        .iter()
                        .all(|(agent, rev)| current(agent) == Some(*rev))
                {
                    continue;
                }
                if entry.revisions.is_empty()
                    && entry.pending.is_empty()
                    && (entry.grid || current(id).is_none())
                {
                    continue;
                }
            }
            entry.revisions.clear();
            entry.pending.clear();
            changed.push(label(*id));
        }
    }
    for label in changed {
        if let Some(window) = app.get_webview_window(&label) {
            app.state::<Boards>().clear(&label);
            let _ = window.set_title(TITLE);
            shell.deliver(&window, json!({"dashboard_invalidated":true}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(agent: Uuid) -> Value {
        json!({"agent":agent.to_string(),"revision":7,"board":{"title":"Current","widgets":[]}})
    }

    #[test]
    fn only_matching_complete_reads_authorize_the_bound_board() {
        let agent = Uuid::new_v4();
        let other = row(Uuid::new_v4());
        for invalid in [
            json!({"rows":[]}),
            json!({"rows":[other]}),
            json!({"rows":[row(agent),other]}),
            json!({"rows":[row(agent)],"stale":true}),
            json!({"rows":[row(agent)],"read_failed":true}),
            json!({"rows":[row(agent)],"pro_required":true}),
        ] {
            let mut entry = Entry::new(false);
            let (id, read) = entry
                .request(agent, &json!({"op":"dashboard","agent":other["agent"]}))
                .unwrap();
            assert_eq!(
                read,
                json!({"op":"popout_dashboard","agent":agent.to_string(),"request_id":id.to_string()})
            );
            let visible = entry
                .reply(agent, id, &json!({"rows":[row(agent)],"hidden":[other]}))
                .unwrap();
            assert_eq!(visible, json!({"rows":[row(agent)]}));
            let refresh = json!({"op":"dashboard_refresh","agent":agent.to_string(),"revision":7});
            let (_, command) = entry.request(agent, &refresh).unwrap();
            assert_eq!(command["op"], "popout_dashboard_refresh");
            assert!(entry.request(agent,&json!({"op":"dashboard_click","agent":other["agent"],"revision":7,"widget":"go"})).is_err());
            assert!(
                entry
                    .request(
                        agent,
                        &json!({"op":"dashboard_hide","agent":agent.to_string()})
                    )
                    .is_err()
            );
            let (id, _) = entry.request(agent, &json!({"op":"dashboard"})).unwrap();
            assert!(Entry::new(false).reply(agent, id, &invalid).is_none());
            let denied = entry.reply(agent, id, &invalid).unwrap();
            assert_eq!(denied["rows"], json!([]));
            assert!(!denied.to_string().contains("Current"));
            assert!(entry.request(agent, &refresh).is_err());
        }
    }

    #[test]
    fn grid_controls_are_bound_to_the_visible_rows_and_current_revisions() {
        let grid = Uuid::new_v4();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut entry = Entry::new(true);
        let (id, request) = entry.request(grid, &json!({"op":"dashboard"})).unwrap();
        assert_eq!(request["op"], "popout_grid");
        let rows = json!({"grid_name":"Ops","rows":[row(a),row(b)]});
        let reply = entry.reply(grid, id, &rows).unwrap();
        assert_eq!(reply["rows"], rows["rows"]);
        let refresh =
            |id: Uuid| json!({"op":"dashboard_refresh","agent":id.to_string(),"revision":7});
        let (_, request) = entry.request(grid, &refresh(b)).unwrap();
        assert_eq!(request["target"], b.to_string());
        assert!(entry.request(grid, &refresh(grid)).is_err());
        let (id, _) = entry.request(grid, &json!({"op":"dashboard"})).unwrap();
        entry.reply(grid, id, &json!({"grid_name":"Ops","rows":[row(a)]}));
        assert!(entry.request(grid, &refresh(b)).is_err());
        assert!(entry.request(grid, &refresh(a)).is_ok());
    }

    #[test]
    fn late_reads_cannot_restore_a_revoked_document() {
        let agent = Uuid::new_v4();
        let mut entry = Entry::new(false);
        let (older, _) = entry.request(agent, &json!({"op":"dashboard"})).unwrap();
        let (newer, _) = entry.request(agent, &json!({"op":"dashboard"})).unwrap();
        entry.reply(agent, newer, &json!({"rows":[]}));
        assert_eq!(
            entry.reply(agent, older, &json!({"rows":[row(agent)]})),
            Some(json!({"unchanged":true}))
        );
        assert!(entry.revisions.is_empty());
    }

    #[test]
    fn later_action_receipts_do_not_swallow_an_earlier_read() {
        let agent = Uuid::new_v4();
        for op in ["dashboard_click", "dashboard_refresh"] {
            let mut entry = Entry::new(false);
            entry.revisions.insert(agent, 7);
            let (read, _) = entry.request(agent, &json!({"op":"dashboard"})).unwrap();
            let (action, _) = entry
                .request(
                    agent,
                    &json!({"op":op,"agent":agent.to_string(),"revision":7,"widget":"go"}),
                )
                .unwrap();
            let receipt = if op == "dashboard_refresh" {
                json!({"refresh_pending":true})
            } else {
                json!({"notice":"Action sent to chat."})
            };
            entry.reply(agent, action, &receipt).unwrap();
            assert_eq!(
                entry.reply(agent, read, &json!({"rows":[row(agent)]})),
                Some(json!({"rows":[row(agent)]}))
            );
        }
    }

    #[test]
    fn closing_and_reopening_a_board_replaces_its_capability_and_filter() {
        let id = Uuid::new_v4();
        let windows = Windows::default();
        let label = label(id);
        let mut first = Entry::new(false);
        first.revisions.insert(id, 1);
        let old = first.page.clone();
        windows.0.lock().unwrap().insert(id, first);
        assert!(windows.may_prepare(&label, &old));
        windows.0.lock().unwrap().remove(&id);
        assert!(!windows.may_prepare(&label, &old));
        let mut next = Entry::new(false);
        next.revisions.insert(id, 1);
        windows.0.lock().unwrap().insert(id, next);
        assert!(!windows.may_prepare(&label, &old));
        assert!(windows.may_prepare(&label, &windows.page(&label).unwrap()));
    }
}
