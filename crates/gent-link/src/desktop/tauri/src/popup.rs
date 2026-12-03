//! A tray click requests a fresh snapshot. Dismissal invalidates any outstanding open.
use crate::{build_window, platform, protocol, shell};
use serde_json::{Value, json};
use std::{sync::Mutex, time::Duration};
use tauri::{AppHandle, Manager, WebviewWindow};
use uuid::Uuid;

// The native grip handlers use these values on the Rust/C/Swift boundary.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
#[repr(i32)]
pub(super) enum ResizeEdge {
    Top = 0,
    Bottom = 1,
    Left = 2,
    BottomLeft = 3,
}

#[derive(Clone, Copy, PartialEq)]
enum Data {
    Waiting,
    Preparing,
    Failed,
}

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Closed,
    Clearing(Uuid),
    Loading {
        request: Uuid,
        // A different ticket proves the shell has reset its previous contents.
        shell_ack: Option<Uuid>,
        covered: bool,
        initial_focus: bool,
        data: Data,
    },
    Open,
}

#[derive(Default)]
pub(super) struct Popup(Mutex<Phase>);

const RENDER_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
enum Action {
    Ignore,
    Menu,
    Close,
    Prepare(Uuid),
    Update,
    ReadFailed,
}

impl Phase {
    fn closed(&self) -> bool {
        matches!(self, Self::Closed | Self::Clearing(_))
    }

    fn covered(&self) -> bool {
        matches!(
            self,
            Self::Clearing(_) | Self::Loading { covered: true, .. }
        )
    }

    fn awaiting_initial_focus(&self) -> bool {
        matches!(
            self,
            Self::Loading {
                shell_ack: Some(_),
                initial_focus: true,
                ..
            }
        )
    }

    fn load(&mut self) -> (Uuid, Uuid) {
        let request = Uuid::new_v4();
        let shell = Uuid::new_v4();
        *self = Self::Loading {
            request,
            shell_ack: Some(shell),
            covered: self.covered(),
            initial_focus: self.closed() || self.awaiting_initial_focus(),
            data: Data::Waiting,
        };
        (request, shell)
    }

    fn may_retry(&self, id: Uuid) -> bool {
        matches!(self, Self::Loading {request, data: Data::Waiting | Data::Failed, ..} if *request == id)
    }

    fn awaiting_renderer(&self, id: Uuid) -> bool {
        matches!(self, Self::Loading {shell_ack:Some(ack), ..} if *ack == id)
            || matches!(self, Self::Loading {request, data:Data::Preparing, ..} if *request == id)
    }

    fn reply(&mut self, value: &Value) -> Action {
        if let Some(id) = value.get("request_id") {
            let Self::Loading { request, data, .. } = self else {
                return Action::Ignore;
            };
            if *data != Data::Waiting
                || id.as_str().and_then(|s| Uuid::parse_str(s).ok()) != Some(*request)
            {
                return Action::Ignore;
            }
            if value["pro_required"] == true {
                return Action::Menu;
            }
            if value["stale"] == true
                || value["read_failed"] == true
                || !value["error"].is_null()
                || !value["rows"].is_array()
            {
                *data = Data::Failed;
                return Action::ReadFailed;
            }
            if value["rows"].as_array().is_some_and(Vec::is_empty) {
                return Action::Menu;
            }
            *data = Data::Preparing;
            Action::Prepare(*request)
        } else if matches!(self, Self::Open) {
            if value["pro_required"] == true
                || (value["rows"].as_array().is_some_and(Vec::is_empty)
                    && value["read_failed"] != true
                    && value["stale"] != true
                    && value["error"].is_null())
            {
                Action::Close
            } else {
                Action::Update
            }
        } else {
            Action::Ignore
        }
    }

    fn acknowledge(&mut self, id: Uuid) -> Ack {
        if *self == Self::Clearing(id) {
            *self = Self::Closed;
            return Ack::Ignore;
        }
        let Self::Loading {
            request,
            shell_ack,
            covered,
            data,
            ..
        } = self
        else {
            return Ack::Ignore;
        };
        if *shell_ack == Some(id) {
            *shell_ack = None;
            if std::mem::take(covered) {
                Ack::Uncover
            } else {
                Ack::Ignore
            }
        } else if *request == id && *data == Data::Preparing && shell_ack.is_none() {
            *self = Self::Open;
            Ack::Snapshot
        } else {
            Ack::Ignore
        }
    }
}

#[derive(Debug, PartialEq)]
enum Ack {
    Ignore,
    Uncover,
    Snapshot,
}

pub(super) fn dismiss(app: &AppHandle) {
    let state = app.state::<Popup>();
    let mut phase = state.0.lock().expect("tray state");
    if phase.closed() {
        return;
    }
    let covered = phase.covered();
    let cleared = Uuid::new_v4();
    *phase = Phase::Clearing(cleared);
    drop(phase);
    if let Some(window) = app.get_webview_window(shell::TRAY) {
        crate::dashboard_fullscreen::escape(app, shell::TRAY);
        let _ = window.hide();
        if covered {
            let _ = uncover(&window);
        }
        app.state::<shell::Shell>()
            .deliver(&window, json!({"visible":false,"cleared_ack":cleared}));
    }
    #[cfg(target_os = "macos")]
    platform::end_tracking();
}

pub(super) fn dismiss_before_shell_ready(app: &AppHandle) -> bool {
    if app
        .state::<Popup>()
        .0
        .lock()
        .expect("tray state")
        .awaiting_initial_focus()
    {
        dismiss(app);
        true
    } else {
        false
    }
}

fn menu(app: &AppHandle) {
    dismiss(app);
    platform::show_menu(app);
}

pub(super) fn activate(app: &AppHandle) {
    let state = app.state::<Popup>();
    let mut phase = state.0.lock().expect("tray state");
    if !phase.closed() {
        drop(phase);
        dismiss(app);
        return;
    }
    let covered = phase.covered();
    let tickets = phase.load();
    drop(phase);
    let window = app
        .get_webview_window(shell::TRAY)
        .map(Ok)
        .unwrap_or_else(|| build_window(app, shell::TRAY));
    let presented = window.and_then(|window| {
        // Even a suspended renderer may still have an old board in its last
        // painted frame. Use the native loading title until the page resets.
        if covered {
            window.set_title("Loading dashboards…")?;
            #[cfg(target_os = "macos")]
            window.set_decorations(true)?;
        }
        platform::show_popup(&window, covered)?;
        if !covered {
            window.as_ref().set_focus()?;
        }
        Ok(window)
    });
    match presented {
        Ok(window) => request_snapshot(&window, tickets, true),
        Err(error) => {
            eprintln!("Gent Desktop could not present the dashboard panel: {error}");
            menu(app);
        }
    }
}

fn watch_renderer(app: &AppHandle, id: Uuid) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(RENDER_TIMEOUT).await;
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if handle
                .state::<Popup>()
                .0
                .lock()
                .expect("tray state")
                .awaiting_renderer(id)
            {
                menu(&handle);
            }
        });
    });
}

fn request_snapshot(window: &WebviewWindow, (id, ack): (Uuid, Uuid), focus_close: bool) {
    window.state::<shell::Shell>().deliver(
        window,
        json!({"tray_loading":id,"shell_ack":ack,"focus_close":focus_close}),
    );
    watch_renderer(window.app_handle(), ack);
    if protocol::write(&json!({"op":"tray_dashboard_open","request_id":id})).is_err() {
        receive(
            window.app_handle(),
            json!({"request_id":id,"read_failed":true}),
        );
    }
}

pub(super) fn visibility_changed(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(shell::TRAY) {
        let state = app.state::<Popup>();
        let mut phase = state.0.lock().expect("tray state");
        if !phase.closed() {
            let tickets = phase.load();
            drop(phase);
            request_snapshot(&window, tickets, false);
        }
    }
}

pub(super) fn retry(window: &WebviewWindow, id: Uuid) {
    let state = window.state::<Popup>();
    let mut phase = state.0.lock().expect("tray state");
    if phase.may_retry(id) {
        let tickets = phase.load();
        drop(phase);
        request_snapshot(window, tickets, false);
    }
}

// The native window is already presented. Showing its child does not activate it.
fn uncover(window: &WebviewWindow) -> tauri::Result<()> {
    window.set_title("Gent Dashboards")?;
    #[cfg(target_os = "macos")]
    {
        window.set_decorations(false)?;
        window.as_ref().show()
    }
    #[cfg(target_os = "linux")]
    platform::uncover_popup(window)
}

pub(super) fn show_prepared(window: &WebviewWindow, id: Uuid) {
    let ack = window
        .state::<Popup>()
        .0
        .lock()
        .expect("tray state")
        .acknowledge(id);
    match ack {
        Ack::Ignore => (),
        Ack::Uncover => {
            // The placeholder had no child responder. Restore keyboard input
            // only inside the window that already owns the native focus.
            let restored = uncover(window).and_then(|()| {
                if window.is_focused()? {
                    window.as_ref().set_focus()?;
                }
                Ok(())
            });
            if restored.is_err() {
                menu(window.app_handle());
            }
        }
        Ack::Snapshot => window
            .state::<shell::Shell>()
            .deliver(window, json!({"visible":true,"request_id":id})),
    }
}

pub(super) fn receive(app: &AppHandle, value: Value) {
    let action = app
        .state::<Popup>()
        .0
        .lock()
        .expect("tray state")
        .reply(&value);
    let message = match action {
        Action::Ignore => return,
        Action::Menu => return menu(app),
        Action::Close => return dismiss(app),
        Action::Prepare(id) => {
            watch_renderer(app, id);
            value
        }
        Action::ReadFailed => json!({"tray_read_failed":value["request_id"]}),
        Action::Update => value,
    };
    if let Some(window) = app.get_webview_window(shell::TRAY) {
        app.state::<shell::Shell>().deliver(&window, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boards(id: Uuid) -> Value {
        json!({"request_id":id, "rows":[{"agent":"publisher"}]})
    }

    #[test]
    fn slow_snapshot_outlives_renderer_watchdog_and_requires_its_own_ack() {
        let mut phase = Phase::Closed;
        let (id, ack) = phase.load();
        assert!(phase.awaiting_initial_focus());
        assert!(phase.awaiting_renderer(ack));
        assert!(!phase.awaiting_renderer(id));
        phase.acknowledge(ack);
        assert!(!phase.awaiting_renderer(ack));
        assert!(!phase.awaiting_initial_focus());
        // No timer remains armed against this pending supervisor read.
        assert!(!phase.awaiting_renderer(id));
        assert_eq!(phase.reply(&json!({"rows":[{}]})), Action::Ignore);
        assert_eq!(phase.acknowledge(id), Ack::Ignore);
        assert_eq!(phase.reply(&boards(id)), Action::Prepare(id));
        assert!(phase.awaiting_renderer(id));
        assert_eq!(phase.acknowledge(id), Ack::Snapshot);
        assert_eq!(phase.acknowledge(id), Ack::Ignore);
        assert!(!phase.awaiting_renderer(id));
        assert_eq!(phase.reply(&boards(id)), Action::Ignore);
        assert_eq!(phase.reply(&json!({"unchanged":true})), Action::Update);
        assert_eq!(phase.reply(&json!({"rows":[]})), Action::Close);
    }

    #[test]
    fn fast_snapshot_waits_for_shell_reset_and_current_gesture() {
        let mut phase = Phase::Closed;
        let (old, old_ack) = phase.load();
        let (id, ack) = phase.load();
        assert_eq!(phase.reply(&boards(old)), Action::Ignore);
        assert_eq!(phase.reply(&boards(id)), Action::Prepare(id));
        assert_eq!(phase.acknowledge(id), Ack::Ignore);
        phase.acknowledge(old_ack);
        assert!(phase.awaiting_renderer(ack));
        phase.acknowledge(ack);
        assert_eq!(phase.acknowledge(id), Ack::Snapshot);
        assert!(!phase.may_retry(id));
    }

    #[test]
    fn dismiss_and_reopen_ignore_late_results_timeouts_and_clear_ack() {
        for staged in [false, true] {
            let mut phase = Phase::Closed;
            let (id, ack) = phase.load();
            if staged {
                phase.reply(&boards(id));
            }
            let clear = Uuid::new_v4();
            phase = Phase::Clearing(clear);
            assert!(phase.closed());
            for reopen in [false, true] {
                if reopen {
                    phase.load();
                }
                assert_eq!(
                    phase.reply(&json!({"request_id":id,"rows":[]})),
                    Action::Ignore
                );
                assert_eq!(phase.reply(&boards(id)), Action::Ignore);
                assert_eq!(phase.acknowledge(id), Ack::Ignore);
                assert_eq!(phase.acknowledge(ack), Ack::Ignore);
                assert!(!phase.awaiting_renderer(ack) && !phase.awaiting_renderer(id));
                assert!(!phase.may_retry(id));
            }
            phase.acknowledge(clear);
            assert!(phase.covered());
        }
    }

    #[test]
    fn only_an_uncleared_previous_frame_needs_a_native_cover() {
        let clear = Uuid::new_v4();
        let mut warm = Phase::Clearing(clear);
        warm.acknowledge(clear);
        for mut phase in [Phase::Closed, warm] {
            phase.load();
            assert!(!phase.covered());
        }
        let mut dirty = Phase::Clearing(clear);
        let (_, ack) = dirty.load();
        assert!(dirty.covered());
        assert_eq!(dirty.acknowledge(ack), Ack::Uncover);
        assert!(!dirty.covered());
    }

    #[test]
    fn empty_and_unpaid_open_menu_but_read_failure_waits_for_user_retry() {
        for value in [
            json!({"rows":[]}),
            json!({"rows":[{}], "pro_required":true}),
        ] {
            let mut phase = Phase::Closed;
            let (id, _) = phase.load();
            let mut reply = value;
            reply["request_id"] = json!(id);
            assert_eq!(phase.reply(&reply), Action::Menu);
        }
        for value in [
            json!({"read_failed":true,"rows":[]}),
            json!({"rows":[{}],"stale":true}),
            json!({"error":"offline"}),
        ] {
            let mut phase = Phase::Closed;
            let (id, ack) = phase.load();
            phase.acknowledge(ack);
            let mut reply = value;
            reply["request_id"] = json!(id);
            assert_eq!(phase.reply(&reply), Action::ReadFailed);
            assert!(!phase.awaiting_renderer(id));
            assert!(phase.may_retry(id));
            let (next, _) = phase.load();
            assert!(!phase.may_retry(id));
            assert_eq!(phase.reply(&reply), Action::Ignore);
            assert_eq!(phase.reply(&boards(id)), Action::Ignore);
            assert_eq!(phase.reply(&boards(next)), Action::Prepare(next));
        }
    }
}
