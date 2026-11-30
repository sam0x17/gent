//! Native window signals cover OS fullscreen changes and keys focused inside board frames.
use std::{cell::OnceCell, ffi::c_void};
use tauri::{AppHandle, Manager, WebviewWindow};

thread_local! {
    static APP: OnceCell<AppHandle> = const { OnceCell::new() };
}

fn label(tray: bool) -> &'static str {
    if tray {
        crate::shell::TRAY
    } else {
        crate::shell::MAIN
    }
}

extern "C" fn escape(tray: bool) -> bool {
    APP.with(|app| {
        app.get()
            .is_some_and(|app| crate::dashboard_fullscreen::escape(app, label(tray)))
    })
}

extern "C" fn exited(tray: bool) {
    APP.with(|app| {
        if let Some(app) = app.get() {
            crate::dashboard_fullscreen::native_exit(app, label(tray));
        }
    });
}

unsafe extern "C" {
    fn gent_fullscreen_state(native: *mut c_void) -> i32;
    fn gent_fullscreen_watch(
        native: *mut c_void,
        tray: bool,
        escape: extern "C" fn(bool) -> bool,
        exited: extern "C" fn(bool),
    );
}

pub(super) fn install(window: &WebviewWindow) -> tauri::Result<()> {
    let tray = window.label() == crate::shell::TRAY;
    let app = window.app_handle().clone();
    window.with_webview(move |view| {
        APP.with(|slot| {
            slot.get_or_init(|| app);
        });
        // with_webview runs on the UI thread; each native observer belongs to this window.
        unsafe { gent_fullscreen_watch(native_handle(&view), tray, escape, exited) };
    })
}

// Both callers obtain the handle inside with_webview on the platform UI thread.
fn native_handle(view: &tauri::webview::PlatformWebview) -> *mut c_void {
    #[cfg(target_os = "linux")]
    {
        use webkit2gtk::glib::object::ObjectType;
        view.inner().as_ptr().cast()
    }
    #[cfg(target_os = "macos")]
    {
        view.ns_window()
    }
}

pub(super) fn is_fullscreen(window: &WebviewWindow) -> tauri::Result<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    window.with_webview(move |view| {
        let _ = tx.send(unsafe { gent_fullscreen_state(native_handle(&view)) });
    })?;
    match rx.recv() {
        Ok(0) => Ok(false),
        Ok(1) => Ok(true),
        _ => Err(tauri::Error::InvalidWindowHandle),
    }
}
