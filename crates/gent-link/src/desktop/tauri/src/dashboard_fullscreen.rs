//! Dashboard fullscreen is scoped to the window that requested it. A window
//! already in OS fullscreen keeps that state when the dashboard controls return.
use crate::{platform, shell};
use serde_json::json;
use std::{collections::HashMap, sync::Mutex};
use tauri::{AppHandle, Manager, WebviewWindow};

#[derive(Clone, Copy)]
struct Session {
    entered_native: bool,
}

#[derive(Default)]
pub(super) struct Fullscreen(Mutex<HashMap<String, Session>>);

impl Fullscreen {
    pub(super) fn active(&self, label: &str) -> bool {
        self.0
            .lock()
            .expect("dashboard fullscreen")
            .contains_key(label)
    }

    pub(super) fn forget(&self, label: &str) -> Option<bool> {
        self.0
            .lock()
            .expect("dashboard fullscreen")
            .remove(label)
            .map(|s| s.entered_native)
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
    let label = window.label();
    if enabled {
        if !state.active(label) {
            // A popout owns its fullscreen state. On its first show GTK may
            // still be mapping the window and have no GdkWindow to query.
            let enter = crate::popout::is_window(label)
                || !crate::fullscreen_native::is_fullscreen(window)?;
            state.0.lock().expect("dashboard fullscreen").insert(
                label.into(),
                Session {
                    entered_native: enter,
                },
            );
            if enter && let Err(error) = change_window(window, true) {
                state.forget(label);
                return Err(error);
            }
        }
    } else if state.forget(label) == Some(true)
        && let Err(error) = change_window(window, false)
    {
        state.0.lock().expect("dashboard fullscreen").insert(
            label.into(),
            Session {
                entered_native: true,
            },
        );
        return Err(error);
    }
    notify(window, enabled);
    Ok(())
}

pub(super) fn cancel_reorder(app: &AppHandle, label: &str) -> bool {
    if !matches!(label, shell::MAIN | shell::TRAY) {
        return false;
    }
    let shell = app.state::<shell::Shell>();
    if let Some(window) = app.get_webview_window(label)
        && shell.page(label).is_ok_and(|page| page.take_reordering())
    {
        shell.deliver(&window, json!({"dashboard_reorder_cancel":true}));
        return true;
    }
    false
}

pub(super) fn escape_key(app: &AppHandle, label: &str) -> bool {
    cancel_reorder(app, label)
        || escape(app, label)
        || (label == shell::TRAY && crate::popup::dismiss_before_shell_ready(app))
}

pub(super) fn escape(app: &AppHandle, label: &str) -> bool {
    let active = app.state::<Fullscreen>().active(label);
    if active
        && let Some(window) = app.get_webview_window(label)
        && let Err(error) = set(&window, false)
    {
        eprintln!("Gent Desktop could not leave dashboard fullscreen: {error}");
    }
    active
}

pub(super) fn native_change(app: &AppHandle, label: &str, active: bool) {
    let state = app.state::<Fullscreen>();
    let Some(window) = app.get_webview_window(label) else {
        return;
    };
    if active {
        if crate::popout::is_window(label) {
            state.0.lock().expect("dashboard fullscreen").insert(
                label.into(),
                Session {
                    entered_native: true,
                },
            );
            notify(&window, true);
        }
    } else if state.forget(label).is_some() {
        notify(&window, false);
    }
}
