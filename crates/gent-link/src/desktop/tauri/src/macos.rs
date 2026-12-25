//! Tauri owns the window and tray. The bundle's native bridge handles Finder's
//! no-argument launch and acknowledges actual UserNotifications submissions.
use serde_json::Value;
use std::{
    error::Error,
    ffi::{CStr, c_char, c_void},
    io, slice,
    sync::OnceLock,
};
use tauri::{
    AppHandle, Manager, WebviewWindow,
    tray::{TrayIcon, TrayIconId},
};

unsafe extern "C" {
    fn gent_mac_hour_cycle() -> i32;
    fn gent_mac_launch() -> i32;
    fn gent_mac_install_tray(
        item: *const c_void,
        click: extern "C" fn(bool),
        dismiss: extern "C" fn(),
        escape_key: extern "C" fn() -> bool,
        read: unsafe extern "C" fn(*const c_char, *mut i32, *mut i32) -> bool,
        save: unsafe extern "C" fn(*const c_char, i32, i32),
        read_dock: unsafe extern "C" fn(*const c_char, *mut i32) -> bool,
        save_dock: unsafe extern "C" fn(*const c_char, i32),
    ) -> bool;
    fn gent_mac_end_tray_tracking();
    fn gent_mac_show_popup(window: *mut c_void) -> bool;
    fn gent_mac_set_tray_fullscreen(window: *mut c_void, enabled: bool) -> bool;
    fn gent_mac_start_move(window: *mut c_void) -> bool;
    fn gent_mac_start_resize(window: *mut c_void, edge: i32) -> bool;
    fn gent_mac_resize_by(window: *mut c_void, dx: i32, dy: i32) -> bool;
    fn gent_mac_initialize(diagnose: bool, reply: extern "C" fn(*const u8, usize));
    fn gent_mac_badge(count: i32);
    fn gent_mac_notification_access(action: i32);
    fn gent_mac_notify(bytes: *const u8, count: usize);
    fn gent_mac_protect_webview(
        view: *mut c_void,
        board_size: *const c_char,
        context: *mut c_void,
        ready: extern "C" fn(*mut c_void, bool, bool),
    );
}

pub(super) fn hour_cycle() -> Option<&'static str> {
    match unsafe { gent_mac_hour_cycle() } {
        12 => Some("h12"),
        24 => Some("h23"),
        _ => None,
    }
}

static TRAY: OnceLock<(AppHandle, TrayIconId)> = OnceLock::new();

extern "C" fn click(context_menu: bool) {
    if let Some((app, _)) = TRAY.get() {
        if context_menu {
            crate::popup::dismiss(app);
            show_menu(app);
        } else {
            crate::popup::activate(app);
        }
    }
}

extern "C" fn dismiss() {
    if let Some((app, _)) = TRAY.get() {
        crate::popup::dismiss(app);
    }
}

extern "C" fn tray_escape_key() -> bool {
    TRAY.get()
        .is_some_and(|(app, _)| crate::dashboard_fullscreen::escape_key(app, crate::shell::TRAY))
}

pub(super) fn install_tray(app: &tauri::App, tray: &TrayIcon) -> tauri::Result<()> {
    let installed = tray.with_inner_tray_icon(|tray| {
        tray.ns_status_item().is_some_and(|item| {
            // Tauri owns the status item and runs this closure on the AppKit thread.
            unsafe {
                gent_mac_install_tray(
                    std::ptr::from_ref(&*item).cast(),
                    click,
                    dismiss,
                    tray_escape_key,
                    crate::tray_sizes::gent_tray_size_read,
                    crate::tray_sizes::gent_tray_size_save,
                    crate::tray_sizes::gent_tray_dock_read,
                    crate::tray_sizes::gent_tray_dock_save,
                )
            }
        })
    })?;
    if !installed {
        return Err(io::Error::other("could not install Gent's status item controls").into());
    }
    TRAY.set((app.handle().clone(), tray.id().clone()))
        .map_err(|_| io::Error::other("Gent's status item is already installed"))?;
    Ok(())
}

pub(super) fn show_menu(app: &AppHandle) {
    if let Some((_, id)) = TRAY.get()
        && let Some(tray) = app.tray_by_id(id)
    {
        let _ = app.run_on_main_thread(move || {
            unsafe { gent_mac_end_tray_tracking() };
            let _ = tray.show_menu();
        });
    }
}

pub(super) fn end_tracking() {
    if let Some((app, _)) = TRAY.get() {
        let _ = app.run_on_main_thread(|| unsafe { gent_mac_end_tray_tracking() });
    }
}

pub(super) fn show_popup(window: &WebviewWindow, covered: bool) -> tauri::Result<()> {
    if covered {
        window.as_ref().hide()?;
    }
    with_panel(
        window,
        "could not show Gent's dashboard panel",
        |ptr| unsafe { gent_mac_show_popup(ptr) },
    )
}

pub(super) fn set_tray_fullscreen(window: &WebviewWindow, enabled: bool) -> tauri::Result<()> {
    with_panel(
        window,
        "could not change dashboard panel fullscreen",
        move |ptr| unsafe { gent_mac_set_tray_fullscreen(ptr, enabled) },
    )
}

pub(super) fn start_move(window: &WebviewWindow) -> tauri::Result<()> {
    with_panel(window, "could not move the dashboard panel", |ptr| unsafe {
        gent_mac_start_move(ptr)
    })
}

pub(super) fn start_resize(
    window: &WebviewWindow,
    edge: crate::popup::ResizeEdge,
) -> tauri::Result<()> {
    with_panel(
        window,
        "could not start resizing the dashboard panel",
        move |ptr| unsafe { gent_mac_start_resize(ptr, edge as i32) },
    )
}

pub(super) fn resize_by(window: &WebviewWindow, dx: i32, dy: i32) -> tauri::Result<()> {
    with_panel(
        window,
        "could not resize the dashboard panel",
        move |ptr| unsafe { gent_mac_resize_by(ptr, dx, dy) },
    )
}

fn with_panel(
    window: &WebviewWindow,
    error: &'static str,
    operation: impl FnOnce(*mut c_void) -> bool + Send + 'static,
) -> tauri::Result<()> {
    if window.label() != crate::shell::TRAY {
        return Err(io::Error::other(error).into());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let popup = window.clone();
    window.run_on_main_thread(move || {
        let result = popup.ns_window().and_then(|ptr| {
            if operation(ptr) {
                Ok(())
            } else {
                Err(io::Error::other(error).into())
            }
        });
        let _ = tx.send(result);
    })?;
    rx.recv()
        .map_err(|_| tauri::Error::FailedToReceiveMessage)?
}

/// Install the resource filter on the WKWebView supplied by Tauri on the UI thread.
pub(super) unsafe fn protect_webview(
    view: *mut c_void,
    board_size: &CStr,
    context: *mut c_void,
    ready: extern "C" fn(*mut c_void, bool, bool),
) {
    unsafe { gent_mac_protect_webview(view, board_size.as_ptr(), context, ready) };
}

pub(super) fn launch_unmanaged() -> Result<(), Box<dyn Error>> {
    // Called on the main thread before Tauri starts its run loop.
    if unsafe { gent_mac_launch() } != 0 {
        return Err(io::Error::other("could not open the Gent Desktop launcher").into());
    }
    Ok(())
}

extern "C" fn reply(bytes: *const u8, count: usize) {
    if !bytes.is_null() {
        // Swift keeps its Data buffer alive for the entire callback.
        let data = unsafe { slice::from_raw_parts(bytes, count) };
        if let Ok(message) = serde_json::from_slice::<Value>(data) {
            if message["page"] == "notification_access" {
                if let Some((app, _)) = TRAY.get()
                    && let Some(window) = app.get_webview_window(crate::shell::MAIN)
                {
                    app.state::<crate::shell::Shell>().deliver(&window, message);
                }
            } else {
                let _ = crate::protocol::write(&message);
            }
        }
    }
}

pub(super) fn initialize(diagnostics: bool) {
    // The Swift bridge retains only the static callback.
    unsafe { gent_mac_initialize(diagnostics, reply) };
}

pub(super) fn notify(fields: &Value) {
    if let Ok(data) = serde_json::to_vec(fields) {
        // Swift decodes and copies the fields before returning.
        unsafe { gent_mac_notify(data.as_ptr(), data.len()) };
    }
}

// The supervisor reader always dispatches frames to the AppKit thread.
pub(super) fn badge(count: u64) {
    unsafe { gent_mac_badge(i32::try_from(count).unwrap_or(i32::MAX)) };
}

pub(super) fn notification_access(
    window: &WebviewWindow,
    action: &str,
) -> Result<(), &'static str> {
    let command = match action {
        "check" => 0,
        "request" => 1,
        "open" => 2,
        _ => return Err("Unknown notification control"),
    };
    if command != 0
        && !(window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false))
    {
        return Err("Use the active Settings window");
    }
    window
        .run_on_main_thread(move || unsafe { gent_mac_notification_access(command) })
        .map_err(|_| "Notification settings unavailable")
}
