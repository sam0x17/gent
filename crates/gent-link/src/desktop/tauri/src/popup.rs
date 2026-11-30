//! A tray click requests a fresh snapshot. Dismissal invalidates any outstanding open.
use crate::{build_window, platform, protocol, shell};
use serde_json::{Value, json};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};
use uuid::Uuid;

// The native grip handlers use these values on the Rust/C/Swift boundary.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
#[repr(i32)]
pub(super) enum ResizeEdge {
    Top = 0,
    Right = 1,
    Bottom = 2,
    Left = 3,
    BottomLeft = 4,
    BottomRight = 5,
}

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Closed,
    Opening(Uuid),
    Open,
}

#[derive(Default)]
pub(super) struct Popup(Mutex<Phase>);

pub(super) fn dismiss(app: &AppHandle) {
    let previous = std::mem::take(&mut *app.state::<Popup>().0.lock().expect("tray state"));
    if previous == Phase::Open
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
    let id = Uuid::new_v4();
    *phase = Phase::Opening(id);
    drop(phase);
    if protocol::write(&json!({"op":"tray_dashboard_open","request_id":id.to_string()})).is_err() {
        dismiss(app);
        platform::show_menu(app);
    }
}

enum Action {
    Ignore,
    Menu,
    Show,
    Update,
    Close,
}

impl Phase {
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
                *self = Phase::Open;
                Action::Show
            } else {
                *self = Phase::Closed;
                Action::Menu
            }
        } else if *self != Phase::Open {
            Action::Ignore
        } else if value["pro_required"] == true
            || value["rows"].as_array().is_some_and(Vec::is_empty)
        {
            Action::Close
        } else {
            Action::Update
        }
    }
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
        Action::Show => {
            let window = app
                .get_webview_window(shell::TRAY)
                .map(Ok)
                .unwrap_or_else(|| build_window(app, shell::TRAY));
            let result = window.and_then(|w| {
                platform::show_popup(&w)?;
                let shell = app.state::<shell::Shell>();
                shell.deliver(&w, value);
                shell.deliver(&w, json!({"visible":true}));
                Ok(())
            });
            if let Err(error) = result {
                eprintln!("Gent Desktop could not show the dashboard panel: {error}");
                dismiss(app);
                platform::show_menu(app);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(matches!(phase.reply(&real), Action::Show));
        assert!(matches!(phase.reply(&real), Action::Ignore));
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
}
