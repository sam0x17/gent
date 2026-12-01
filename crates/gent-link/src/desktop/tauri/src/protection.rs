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

#[cfg(target_os = "linux")]
thread_local! {
    static MAIN_VIEW: std::cell::OnceCell<webkit2gtk::glib::WeakRef<webkit2gtk::WebView>> =
        const { std::cell::OnceCell::new() };
}

#[cfg(target_os = "linux")]
pub(super) fn main_view() -> tauri::Result<webkit2gtk::WebView> {
    MAIN_VIEW
        .with(|view| view.get().and_then(|view| view.upgrade()))
        .ok_or(tauri::Error::InvalidWindowHandle)
}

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
    #[cfg(target_os = "linux")]
    let label = window.label().to_owned();
    window.with_webview(move |webview| {
        let context = Box::into_raw(Box::new(sender)).cast::<c_void>();
        #[cfg(target_os = "linux")]
        {
            use webkit2gtk::{
                WebViewExt,
                glib::object::{ObjectExt, ObjectType},
            };
            unsafe extern "C" {
                fn gent_protect_webkit(
                    view: *mut std::ffi::c_void,
                    board_size: *const std::ffi::c_char,
                    context: *mut c_void,
                    ready: extern "C" fn(*mut c_void, bool, bool),
                );
            }
            let view = webview.inner();
            if label == crate::shell::MAIN && view.is_ephemeral() {
                MAIN_VIEW.with(|main| {
                    main.get_or_init(|| view.downgrade());
                });
            } else if crate::popout::is_window(&label)
                && !main_view().is_ok_and(|main| {
                    view.is_ephemeral()
                        && view.context() == main.context()
                        && view.user_content_manager() != main.user_content_manager()
                        && view.settings() != main.settings()
                })
            {
                installed(context, false, false);
                return;
            }
            // Each viewer installs the filter on its own content manager.
            unsafe {
                gent_protect_webkit(
                    view.as_ptr().cast(),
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
