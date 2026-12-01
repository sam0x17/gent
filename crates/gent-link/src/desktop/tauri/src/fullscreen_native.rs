//! Native window signals cover OS fullscreen changes and keys focused inside board frames.
use std::{
    cell::OnceCell,
    ffi::{CStr, CString, c_char, c_void},
};
use tauri::{AppHandle, Manager, WebviewWindow};

thread_local! {
    static APP: OnceCell<AppHandle> = const { OnceCell::new() };
}

// Native hooks copy the label at install and pass it back on the UI thread.
extern "C" fn escape(label: *const c_char) -> bool {
    let Ok(label) = unsafe { CStr::from_ptr(label) }.to_str() else {
        return false;
    };
    APP.with(|app| {
        app.get()
            .is_some_and(|app| crate::dashboard_fullscreen::escape_key(app, label))
    })
}

extern "C" fn changed(label: *const c_char, active: bool) {
    let Ok(label) = unsafe { CStr::from_ptr(label) }.to_str() else {
        return;
    };
    APP.with(|app| {
        if let Some(app) = app.get() {
            crate::dashboard_fullscreen::native_change(app, label, active);
        }
    });
}

unsafe extern "C" {
    fn gent_fullscreen_state(native: *mut c_void) -> i32;
    fn gent_fullscreen_watch(
        native: *mut c_void,
        label: *const c_char,
        escape: extern "C" fn(*const c_char) -> bool,
        changed: extern "C" fn(*const c_char, bool),
    );
}

pub(super) fn install(window: &WebviewWindow) -> tauri::Result<()> {
    let label = CString::new(window.label()).expect("valid Tauri window label");
    let app = window.app_handle().clone();
    window.with_webview(move |view| {
        APP.with(|slot| {
            slot.get_or_init(|| app);
        });
        unsafe { gent_fullscreen_watch(native_handle(&view), label.as_ptr(), escape, changed) };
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
