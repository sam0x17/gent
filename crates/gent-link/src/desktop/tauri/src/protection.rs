//! Wait for the native WebKit filter before handing a private board to a frame.
use std::{
    ffi::{CStr, c_void},
    time::Duration,
};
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

pub(super) struct Filter(watch::Sender<Policy>);

impl Default for Filter {
    fn default() -> Self {
        Self(watch::channel(Policy::Starting).0)
    }
}

// Each native install invokes its callback exactly once. Its sender belongs to
// that webview, including when it finishes after the window has been closed.
extern "C" fn installed(context: *mut c_void, ok: bool, scripts: bool) {
    let sender = unsafe { Box::from_raw(context.cast::<watch::Sender<Policy>>()) };
    sender.send_replace(if ok {
        Policy::Ready { scripts }
    } else {
        Policy::Failed
    });
}

pub(super) fn install(window: &WebviewWindow, filter: &Filter) -> tauri::Result<()> {
    let sender = filter.0.clone();
    window.with_webview(move |webview| {
        let context = Box::into_raw(Box::new(sender)).cast::<c_void>();
        #[cfg(target_os = "linux")]
        {
            use webkit2gtk::glib::object::ObjectType;
            unsafe extern "C" {
                fn gent_protect_webkit(
                    view: *mut std::ffi::c_void,
                    board_size: *const std::ffi::c_char,
                    context: *mut c_void,
                    ready: extern "C" fn(*mut c_void, bool, bool),
                );
            }
            // The native filter retains its content manager for the async compile.
            unsafe {
                gent_protect_webkit(
                    webview.inner().as_ptr().cast(),
                    BOARD_SIZE.as_ptr(),
                    context,
                    installed,
                );
            }
        }
        #[cfg(target_os = "macos")]
        unsafe {
            crate::macos::protect_webview(webview.inner(), BOARD_SIZE, context, installed);
        }
    })
}

impl Filter {
    pub(super) async fn scripts(&self) -> Result<bool, &'static str> {
        let mut receiver = self.0.subscribe();
        let ready = receiver.wait_for(|p| !matches!(p, Policy::Starting));
        match tokio::time::timeout(Duration::from_secs(10), ready).await {
            Ok(Ok(value)) => match *value {
                Policy::Ready { scripts } => Ok(scripts),
                _ => Err("Private board isolation unavailable"),
            },
            _ => Err("Private board isolation unavailable"),
        }
    }
}
