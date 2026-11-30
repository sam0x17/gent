//! Dashboard fullscreen is scoped to the window that requested it. A window
//! already in OS fullscreen keeps that state when the dashboard controls return.
use crate::{platform, shell};
use serde_json::json;
use std::sync::Mutex;
use tauri::{AppHandle, Manager, WebviewWindow};

#[derive(Clone, Copy)]
struct Session {
    entered_native: bool,
}

#[derive(Default)]
pub(super) struct Fullscreen {
    main: Mutex<Option<Session>>,
    tray: Mutex<Option<Session>>,
}

impl Fullscreen {
    fn session(&self, label: &str) -> &Mutex<Option<Session>> {
        match label {
            shell::MAIN => &self.main,
            shell::TRAY => &self.tray,
            _ => unreachable!("fullscreen is available only to the two presenter windows"),
        }
    }
}

fn notify(window: &WebviewWindow, enabled: bool) {
    window
        .state::<shell::Shell>()
        .deliver(window, json!({"dashboard_fullscreen":enabled}));
}

fn change_window(window: &WebviewWindow, enabled: bool) -> tauri::Result<()> {
    if window.label() == shell::TRAY {
        platform::set_tray_fullscreen(window, enabled)
    } else {
        window.set_fullscreen(enabled)
    }
}

pub(super) fn set(window: &WebviewWindow, enabled: bool) -> tauri::Result<()> {
    let state = window.state::<Fullscreen>();
    let session = state.session(window.label());
    if enabled {
        if session.lock().expect("dashboard fullscreen").is_none() {
            let entered_native = !crate::fullscreen_native::is_fullscreen(window)?;
            *session.lock().expect("dashboard fullscreen") = Some(Session { entered_native });
            if entered_native && let Err(error) = change_window(window, true) {
                session.lock().expect("dashboard fullscreen").take();
                return Err(error);
            }
        }
    } else {
        // Native transitions can synchronously deliver window notifications.
        let previous = session.lock().expect("dashboard fullscreen").take();
        if previous.is_some_and(|s| s.entered_native)
            && let Err(error) = change_window(window, false)
        {
            *session.lock().expect("dashboard fullscreen") = previous;
            return Err(error);
        }
    }
    let active = session.lock().expect("dashboard fullscreen").is_some();
    notify(window, active);
    Ok(())
}

// Also used on window dismissal and when a menu action switches away from Dashboard.
pub(super) fn escape(app: &AppHandle, label: &str) -> bool {
    let active = app
        .state::<Fullscreen>()
        .session(label)
        .lock()
        .expect("dashboard fullscreen")
        .is_some();
    if active
        && let Some(window) = app.get_webview_window(label)
        && let Err(error) = set(&window, false)
    {
        eprintln!("Gent Desktop could not leave dashboard fullscreen: {error}");
    }
    active
}

pub(super) fn native_exit(app: &AppHandle, label: &str) {
    let was_active = app
        .state::<Fullscreen>()
        .session(label)
        .lock()
        .expect("dashboard fullscreen")
        .take()
        .is_some();
    if was_active && let Some(window) = app.get_webview_window(label) {
        notify(&window, false);
    }
}
