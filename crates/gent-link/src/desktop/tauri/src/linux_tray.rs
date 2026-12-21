//! Linux panels send primary activation and context-menu requests over D-Bus.
//! GTK owns the local fallback menu and the XEmbed icon on legacy panels.
mod sway;

use std::{
    cell::OnceCell,
    ffi::{CStr, CString, c_char, c_void},
};
use tauri::{
    App, AppHandle, WebviewWindow, Wry,
    image::Image,
    menu::{Menu, MenuItemKind},
};
use webkit2gtk::glib::object::ObjectType;

thread_local! {
    static APP: OnceCell<AppHandle> = const { OnceCell::new() };
}

unsafe extern "C" {
    fn gent_tray_init(
        pixels: *const u8,
        width: u32,
        height: u32,
        primary: extern "C" fn(),
        dismiss: extern "C" fn(),
        action: extern "C" fn(*const c_char),
    );
    fn gent_tray_item(id: *const c_char, label: *const c_char, enabled: bool);
    fn gent_tray_start();
    fn gent_tray_status(label: *const c_char);
    fn gent_tray_progress(update: bool, label: *const c_char);
    fn gent_tray_primary(label: *const c_char, enabled: bool);
    fn gent_tray_open_menu();
    fn gent_tray_present(webview: *mut c_void, covered: bool);
    fn gent_tray_uncover(webview: *mut c_void);
    fn gent_dashboard_start_move(window: *mut c_void) -> i32;
    fn gent_dashboard_start_resize(window: *mut c_void, edge: i32) -> i32;
    fn gent_dashboard_fullscreen(window: *mut c_void, enabled: i32);
    fn gent_dashboard_resize_by(window: *mut c_void, dx: i32, dy: i32);
}

extern "C" fn primary() {
    APP.with(|app| {
        if let Some(app) = app.get() {
            crate::popup::activate(app);
        }
    });
}

extern "C" fn dismiss() {
    APP.with(|app| {
        if let Some(app) = app.get() {
            crate::popup::dismiss(app);
        }
    });
}

extern "C" fn action(id: *const c_char) {
    // The GTK/DBusMenu item owns its NUL-terminated copy for the entire callback.
    if let Ok(id) = unsafe { CStr::from_ptr(id) }.to_str() {
        APP.with(|app| {
            if let Some(app) = app.get() {
                crate::menu_action(app, id);
            }
        });
    }
}

pub(super) fn install(app: &App, menu: &Menu<Wry>) -> tauri::Result<()> {
    let icon = Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    APP.with(|slot| slot.set(app.handle().clone()))
        .map_err(|_| std::io::Error::other("Linux tray already installed"))?;
    // Native callbacks and all GTK work run on the presenter's main thread.
    // The native side copies the image and each item's id and label.
    unsafe {
        gent_tray_init(
            icon.rgba().as_ptr(),
            icon.width(),
            icon.height(),
            primary,
            dismiss,
            action,
        )
    };
    for item in menu.items()? {
        match item {
            MenuItemKind::MenuItem(item) => {
                let string = |s: &str| CString::new(s).map_err(std::io::Error::other);
                let id = string(item.id().as_ref())?;
                let label = string(&item.text()?)?;
                unsafe { gent_tray_item(id.as_ptr(), label.as_ptr(), item.is_enabled()?) };
            }
            MenuItemKind::Predefined(_) => unsafe {
                gent_tray_item(std::ptr::null(), std::ptr::null(), false)
            },
            _ => return Err(std::io::Error::other("Unsupported Linux tray menu item").into()),
        }
    }
    unsafe { gent_tray_start() };
    Ok(())
}

pub(super) fn set_progress(update: bool, label: Option<&str>) {
    if let Ok(label) = CString::new(label.unwrap_or_default()) {
        unsafe { gent_tray_progress(update, label.as_ptr()) };
    }
}

pub(super) fn set_primary(label: &str, enabled: bool) {
    if let Ok(label) = CString::new(label) {
        unsafe { gent_tray_primary(label.as_ptr(), enabled) };
    }
}

pub(super) fn set_status(label: &str) {
    if let Ok(label) = CString::new(label) {
        unsafe { gent_tray_status(label.as_ptr()) };
    }
}

pub(super) fn show_menu(_app: &AppHandle) {
    unsafe { gent_tray_open_menu() };
}

pub(super) fn show_popup(window: &WebviewWindow, covered: bool) -> tauri::Result<()> {
    window.with_webview(move |view| unsafe {
        gent_tray_present(view.inner().as_ptr().cast(), covered)
    })
}

pub(super) fn uncover_popup(window: &WebviewWindow) -> tauri::Result<()> {
    window.with_webview(|view| unsafe { gent_tray_uncover(view.inner().as_ptr().cast()) })
}

pub(super) fn start_move(window: &WebviewWindow) -> tauri::Result<()> {
    let gtk = window.gtk_window()?;
    if unsafe { gent_dashboard_start_move(gtk.as_ptr().cast()) } == 0 {
        return Err(std::io::Error::other("Dashboard docking is unavailable for this drag").into());
    }
    Ok(())
}

pub(super) fn start_resize(
    window: &WebviewWindow,
    edge: crate::popup::ResizeEdge,
) -> tauri::Result<()> {
    let gtk = window.gtk_window()?;
    if unsafe { gent_dashboard_start_resize(gtk.as_ptr().cast(), edge as i32) } == 0 {
        return Err(std::io::Error::other("Hold the primary button on the resize grip").into());
    }
    Ok(())
}

pub(super) fn resize_by(window: &WebviewWindow, dx: i32, dy: i32) -> tauri::Result<()> {
    let gtk = window.gtk_window()?;
    unsafe { gent_dashboard_resize_by(gtk.as_ptr().cast(), dx, dy) };
    Ok(())
}

pub(super) fn set_tray_fullscreen(window: &WebviewWindow, enabled: bool) -> tauri::Result<()> {
    let gtk = window.gtk_window()?;
    unsafe { gent_dashboard_fullscreen(gtk.as_ptr().cast(), enabled.into()) };
    Ok(())
}
