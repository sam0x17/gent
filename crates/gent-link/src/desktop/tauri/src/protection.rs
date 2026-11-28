//! Wait for the native WebKit filter before handing a private board to a frame.
use std::{sync::OnceLock, time::Duration};
use tauri::WebviewWindow;
use tokio::sync::watch;

#[derive(Clone, Copy)]
enum Policy {
    Starting,
    Failed,
    Ready { scripts: bool },
}

fn policy() -> &'static watch::Sender<Policy> {
    static STATUS: OnceLock<watch::Sender<Policy>> = OnceLock::new();
    STATUS.get_or_init(|| watch::channel(Policy::Starting).0)
}

extern "C" fn installed(ok: bool, scripts: bool) {
    policy().send_replace(if ok {
        Policy::Ready { scripts }
    } else {
        Policy::Failed
    });
}

#[cfg(target_os = "macos")]
extern "C" fn mac_installed(ok: bool) {
    // WKContentRuleList governs resource loads. WKWebView on macOS does not
    // expose WebKitGTK's public per-view switch for peer connections.
    installed(ok, false);
}

pub(super) fn install(window: &WebviewWindow) -> tauri::Result<()> {
    window.with_webview(|webview| {
        #[cfg(target_os = "linux")]
        {
            use webkit2gtk::glib::object::ObjectType;
            unsafe extern "C" {
                fn gent_protect_webkit(
                    view: *mut std::ffi::c_void,
                    ready: extern "C" fn(bool, bool),
                );
            }
            // The native filter retains its content manager for the async compile.
            unsafe {
                gent_protect_webkit(webview.inner().as_ptr().cast(), installed);
            }
        }
        #[cfg(target_os = "macos")]
        unsafe {
            crate::macos::protect_webview(webview.inner(), mac_installed);
        }
    })
}

pub(super) async fn scripts() -> Result<bool, &'static str> {
    let mut receiver = policy().subscribe();
    let ready = receiver.wait_for(|p| !matches!(p, Policy::Starting));
    match tokio::time::timeout(Duration::from_secs(10), ready).await {
        Ok(Ok(value)) => match *value {
            Policy::Ready { scripts } => Ok(scripts),
            _ => Err("Private board isolation unavailable"),
        },
        _ => Err("Private board isolation unavailable"),
    }
}
