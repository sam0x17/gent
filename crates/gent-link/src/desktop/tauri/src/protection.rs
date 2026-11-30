//! Wait for the native WebKit filter before handing a private board to a frame.
use std::{ffi::CStr, sync::OnceLock, time::Duration};
use tauri::WebviewWindow;
use tokio::sync::watch;

// Both engines inject at document end so static boards can report their initial
// layout without relying on a load handler in a script-sandboxed document.
const BOARD_SIZE: &CStr =
    match CStr::from_bytes_with_nul(concat!(include_str!("board_size.js"), "\0").as_bytes()) {
        Ok(script) => script,
        Err(_) => panic!("board sizing script must contain no NUL bytes"),
    };

#[derive(Clone, Copy)]
enum Policy {
    Starting,
    Failed,
    Ready { scripts: bool },
}

fn policy(tray: bool) -> &'static watch::Sender<Policy> {
    static MAIN: OnceLock<watch::Sender<Policy>> = OnceLock::new();
    static TRAY: OnceLock<watch::Sender<Policy>> = OnceLock::new();
    let state = if tray { &TRAY } else { &MAIN };
    state.get_or_init(|| watch::channel(Policy::Starting).0)
}

fn record(tray: bool, ok: bool, scripts: bool) {
    policy(tray).send_replace(if ok {
        Policy::Ready { scripts }
    } else {
        Policy::Failed
    });
}

#[cfg(target_os = "linux")]
extern "C" fn main_installed(ok: bool, scripts: bool) {
    record(false, ok, scripts);
}
#[cfg(target_os = "linux")]
extern "C" fn tray_installed(ok: bool, scripts: bool) {
    record(true, ok, scripts);
}

// WKContentRuleList governs resource loads; macOS does not expose a public
// per-view WebRTC switch, so HTML boards there remain static.
#[cfg(target_os = "macos")]
extern "C" fn main_installed(ok: bool) {
    record(false, ok, false);
}
#[cfg(target_os = "macos")]
extern "C" fn tray_installed(ok: bool) {
    record(true, ok, false);
}

pub(super) fn install(window: &WebviewWindow) -> tauri::Result<()> {
    let tray = window.label() == crate::shell::TRAY;
    policy(tray).send_replace(Policy::Starting);
    window.with_webview(move |webview| {
        let installed = if tray { tray_installed } else { main_installed };
        #[cfg(target_os = "linux")]
        {
            use webkit2gtk::glib::object::ObjectType;
            unsafe extern "C" {
                fn gent_protect_webkit(
                    view: *mut std::ffi::c_void,
                    board_size: *const std::ffi::c_char,
                    ready: extern "C" fn(bool, bool),
                );
            }
            // The native filter retains its content manager for the async compile.
            unsafe {
                gent_protect_webkit(
                    webview.inner().as_ptr().cast(),
                    BOARD_SIZE.as_ptr(),
                    installed,
                );
            }
        }
        #[cfg(target_os = "macos")]
        unsafe {
            crate::macos::protect_webview(webview.inner(), BOARD_SIZE, installed);
        }
    })
}

pub(super) async fn scripts(label: &str) -> Result<bool, &'static str> {
    let mut receiver = policy(label == crate::shell::TRAY).subscribe();
    let ready = receiver.wait_for(|p| !matches!(p, Policy::Starting));
    match tokio::time::timeout(Duration::from_secs(10), ready).await {
        Ok(Ok(value)) => match *value {
            Policy::Ready { scripts } => Ok(scripts),
            _ => Err("Private board isolation unavailable"),
        },
        _ => Err("Private board isolation unavailable"),
    }
}
