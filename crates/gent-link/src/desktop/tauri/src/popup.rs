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

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Closed,
    Opening(Uuid),
    Preparing(Uuid),
    Open,
}

#[derive(Default)]
pub(super) struct Popup(Mutex<Phase>);

const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn dismiss(app: &AppHandle) {
    let previous = std::mem::take(&mut *app.state::<Popup>().0.lock().expect("tray state"));
    finish_dismiss(app, previous);
}

fn finish_dismiss(app: &AppHandle, previous: Phase) {
    if matches!(previous, Phase::Preparing(_) | Phase::Open)
        && let Some(window) = app.get_webview_window(shell::TRAY)
    {
        crate::dashboard_fullscreen::escape(app, shell::TRAY);
        let _ = window.hide();
        app.state::<shell::Shell>()
            .deliver(&window, json!({"visible":false}));
    }
    #[cfg(target_os = "macos")]
    if previous != Phase::Closed {
        platform::end_tracking();
    }
}

pub(super) fn activate(app: &AppHandle) {
    let state = app.state::<Popup>();
    let mut phase = state.0.lock().expect("tray state");
    if *phase != Phase::Closed {
        drop(phase);
        dismiss(app);
        return;
    }
    let id = phase.begin_open();
    drop(phase);
    request_snapshot(app, id);
}

fn request_snapshot(app: &AppHandle, id: Uuid) {
    if protocol::write(&json!({"op":"tray_dashboard_open","request_id":id.to_string()})).is_err() {
        fallback(app, id);
        return;
    }
    // Bound the supervisor read and the hidden page's readiness acknowledgment
    // together. A replacement snapshot has its own UUID and deadline.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(OPEN_TIMEOUT).await;
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || fallback(&handle, id));
    });
}

fn fallback(app: &AppHandle, id: Uuid) {
    let previous = app
        .state::<Popup>()
        .0
        .lock()
        .expect("tray state")
        .take_pending(id);
    if let Some(previous) = previous {
        finish_dismiss(app, previous);
        platform::show_menu(app);
    }
}

pub(super) fn visibility_changed(app: &AppHandle) {
    let state = app.state::<Popup>();
    let replacement = state.0.lock().expect("tray state").invalidate_pending();
    if let Some(window) = app.get_webview_window(shell::TRAY) {
        app.state::<shell::Shell>()
            .deliver(&window, json!({"dashboard_visibility_changed":true}));
    }
    if let Some(id) = replacement {
        request_snapshot(app, id);
    }
}

enum Action {
    Ignore,
    Menu,
    Prepare,
    Update,
    Close,
}

impl Phase {
    fn take_pending(&mut self, id: Uuid) -> Option<Self> {
        matches!(self, Self::Opening(pending) | Self::Preparing(pending) if *pending == id)
            .then(|| std::mem::take(self))
    }

    fn begin_open(&mut self) -> Uuid {
        let id = Uuid::new_v4();
        *self = Phase::Opening(id);
        id
    }

    fn invalidate_pending(&mut self) -> Option<Uuid> {
        matches!(self, Self::Opening(_) | Self::Preparing(_)).then(|| self.begin_open())
    }

    fn reply(&mut self, value: &Value) -> Action {
        if let Some(id) = value.get("request_id") {
            let Phase::Opening(pending) = self else {
                return Action::Ignore;
            };
            if id.as_str().and_then(|s| Uuid::parse_str(s).ok()) != Some(*pending) {
                return Action::Ignore;
            }
            if value["rows"].as_array().is_some_and(|r| !r.is_empty())
                && value["pro_required"] != true
                && value["stale"] != true
                && value["error"].is_null()
                && value["read_failed"] != true
            {
                *self = Phase::Preparing(*pending);
                Action::Prepare
            } else {
                *self = Phase::Closed;
                Action::Menu
            }
        } else if !matches!(self, Phase::Preparing(_) | Phase::Open) {
            Action::Ignore
        } else if value["pro_required"] == true
            || value["rows"].as_array().is_some_and(Vec::is_empty)
        {
            Action::Close
        } else {
            Action::Update
        }
    }

    fn ready_to_show(&mut self, id: Uuid) -> bool {
        if *self != Phase::Preparing(id) {
            return false;
        }
        *self = Phase::Open;
        true
    }
}

pub(super) fn show_prepared(window: &WebviewWindow, id: Uuid) {
    let app = window.app_handle();
    if !app
        .state::<Popup>()
        .0
        .lock()
        .expect("tray state")
        .ready_to_show(id)
    {
        return;
    }
    // The page has installed its handlers and selected its initial control.
    // The hidden webview still needs to become the native keyboard responder.
    if let Err(error) = platform::show_popup(window).and_then(|()| window.as_ref().set_focus()) {
        eprintln!("Gent Desktop could not show the dashboard panel: {error}");
        dismiss(app);
        platform::show_menu(app);
        return;
    }
    app.state::<shell::Shell>()
        .deliver(window, json!({"visible":true}));
}

pub(super) fn receive(app: &AppHandle, value: Value) {
    let action = app
        .state::<Popup>()
        .0
        .lock()
        .expect("tray state")
        .reply(&value);
    match action {
        Action::Ignore => (),
        Action::Menu => platform::show_menu(app),
        Action::Close => dismiss(app),
        Action::Update => {
            if let Some(window) = app.get_webview_window(shell::TRAY) {
                app.state::<shell::Shell>().deliver(&window, value);
            }
        }
        Action::Prepare => {
            match app
                .get_webview_window(shell::TRAY)
                .map(Ok)
                .unwrap_or_else(|| build_window(app, shell::TRAY))
            {
                Ok(window) => app.state::<shell::Shell>().deliver(&window, value),
                Err(error) => {
                    eprintln!("Gent Desktop could not create the dashboard panel: {error}");
                    dismiss(app);
                    platform::show_menu(app);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_only_closes_the_current_pending_gesture_once() {
        let id = Uuid::new_v4();
        let late = json!({"request_id":id,"rows":[]});
        for mut phase in [Phase::Opening(id), Phase::Preparing(id)] {
            assert!(phase.take_pending(Uuid::new_v4()).is_none());
            assert!(phase.take_pending(id).is_some());
            assert!(phase.take_pending(id).is_none());
            assert!(matches!(phase.reply(&late), Action::Ignore));
            assert!(!phase.ready_to_show(id));
        }
        let mut phase = Phase::Preparing(id);
        let replacement = phase.invalidate_pending().unwrap();
        assert!(phase.take_pending(id).is_none());
        let rows = json!({"request_id":replacement,"rows":[{}]});
        assert!(matches!(phase.reply(&rows), Action::Prepare));
        assert!(phase.ready_to_show(replacement));
        assert!(phase.take_pending(replacement).is_none());
        assert!(matches!(phase, Phase::Open));
    }

    #[test]
    fn only_the_current_open_can_show_a_panel_or_menu() {
        let old = Uuid::new_v4();
        let current = Uuid::new_v4();
        let mut phase = Phase::Opening(current);
        assert!(matches!(
            phase.reply(&json!({"request_id":old.to_string(),"rows":[]})),
            Action::Ignore
        ));
        assert!(matches!(phase.reply(&json!({"rows":[{}]})), Action::Ignore));
        let real = json!({"request_id":current.to_string(),"rows":[{"agent":"publisher"}]});
        assert!(matches!(phase.reply(&real), Action::Prepare));
        assert!(matches!(phase.reply(&real), Action::Ignore));
        assert!(!phase.ready_to_show(old));
        assert!(phase.ready_to_show(current));
        assert!(!phase.ready_to_show(current));
        assert!(!Phase::Closed.ready_to_show(current));
        assert!(matches!(
            phase.reply(&json!({"unchanged":true})),
            Action::Update
        ));
        assert!(matches!(
            phase.reply(&json!({"rows":[],"example":{}})),
            Action::Close
        ));
        assert!(matches!(Phase::Closed.reply(&real), Action::Ignore));
        for unavailable in [
            json!({"rows":[],"example":{}}),
            json!({"rows":[{}],"stale":true}),
            json!({"read_failed":true}),
        ] {
            let mut value = unavailable;
            value["request_id"] = current.to_string().into();
            assert!(matches!(
                Phase::Opening(current).reply(&value),
                Action::Menu
            ));
        }
    }

    #[test]
    fn hiding_boards_during_preparation_invalidates_both_reply_and_acknowledgment() {
        let old = Uuid::new_v4();
        for mut phase in [Phase::Opening(old), Phase::Preparing(old)] {
            let fresh = phase.invalidate_pending().unwrap();
            assert!(!phase.ready_to_show(old));
            assert!(matches!(
                phase.reply(&json!({"request_id":old,"rows":[{}]})),
                Action::Ignore
            ));
            assert!(matches!(
                phase.reply(&json!({"request_id":fresh,"rows":[]})),
                Action::Menu
            ));
        }
        assert!(Phase::Closed.invalidate_pending().is_none());
        assert!(Phase::Open.invalidate_pending().is_none());
    }
}
