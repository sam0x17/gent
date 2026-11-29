//! Tauri owns the window and tray. The bundle's native bridge handles Finder's
//! no-argument launch and acknowledges actual UserNotifications submissions.
use serde_json::Value;
use std::{error::Error, ffi::c_void, io, slice};

unsafe extern "C" {
    fn gent_mac_hour_cycle() -> i32;
    fn gent_mac_launch() -> i32;
    fn gent_mac_size_tray_item(item: *const c_void);
    fn gent_mac_initialize(diagnose: bool, reply: extern "C" fn(*const u8, usize));
    fn gent_mac_notify(bytes: *const u8, count: usize);
    fn gent_mac_protect_webview(view: *mut c_void, ready: extern "C" fn(bool));
}

pub(super) fn hour_cycle() -> Option<&'static str> {
    match unsafe { gent_mac_hour_cycle() } {
        12 => Some("h12"),
        24 => Some("h23"),
        _ => None,
    }
}

/// Apply the original Gent status-item dimensions to a live AppKit NSStatusItem.
pub(super) unsafe fn size_tray_item(item: *const c_void) {
    unsafe { gent_mac_size_tray_item(item) };
}

/// Install the resource filter on the WKWebView supplied by Tauri on the UI thread.
pub(super) unsafe fn protect_webview(view: *mut c_void, ready: extern "C" fn(bool)) {
    unsafe { gent_mac_protect_webview(view, ready) };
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
        if let Ok(message) = serde_json::from_slice(data) {
            let _ = crate::protocol::write(&message);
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
