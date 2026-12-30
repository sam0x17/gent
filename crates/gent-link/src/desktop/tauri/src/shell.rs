use crate::{board::Boards, protocol};
use serde_json::Value;
use std::{
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tauri::{Manager, Url, WebviewWindow};
use uuid::Uuid;

pub(crate) const MAIN: &str = "main";
pub(crate) const TRAY: &str = "tray-dashboard";

pub(crate) struct Shell {
    main: Arc<Page>,
    tray: Arc<Page>,
    appearance: Mutex<String>,
    pub(super) popouts: crate::popout::Windows,
}

pub(crate) struct Page {
    // Each trusted top frame gets its own capability and startup queue.
    key: String,
    file: &'static str,
    pub(super) protection: crate::protection::Filter,
    reordering: AtomicBool,
    initial: Mutex<Option<Vec<Value>>>,
}

impl Shell {
    pub(crate) fn new() -> Self {
        Self {
            main: Arc::new(Page::new("index.html")),
            tray: Arc::new(Page::new("tray.html")),
            appearance: Mutex::new("system".to_owned()),
            popouts: Default::default(),
        }
    }

    // Secondary windows can open long after the owner loaded the preferences.
    // Forward just the appearance, never the main window's other settings.
    pub(super) fn set_appearance(&self, app: &tauri::AppHandle, mode: &str) {
        {
            let mut saved = self.appearance.lock().expect("desktop appearance");
            if *saved == mode {
                return;
            }
            *saved = mode.to_owned();
        }
        for (label, window) in app.webview_windows() {
            if label != MAIN {
                self.deliver(&window, serde_json::json!({"appearance":mode}));
            }
        }
    }

    pub(crate) fn page(&self, label: &str) -> Result<Arc<Page>, &'static str> {
        match label {
            MAIN => Ok(self.main.clone()),
            TRAY => Ok(self.tray.clone()),
            _ => self.popouts.page(label).ok_or("Unknown desktop window"),
        }
    }

    fn authorize(
        &self,
        label: &str,
        url: Option<&Url>,
        key: &str,
    ) -> Result<Arc<Page>, &'static str> {
        let page = self.page(label)?;
        if key == page.key && url.is_some_and(|url| trusted(url, page.file)) {
            Ok(page)
        } else {
            Err("This page cannot control Gent Desktop")
        }
    }

    pub(crate) fn deliver(&self, window: &WebviewWindow, value: Value) {
        if let Ok(page) = self.page(window.label()) {
            page.deliver(window, value);
        }
    }
}

impl Page {
    pub(super) fn new(file: &'static str) -> Self {
        Self {
            file,
            protection: Default::default(),
            reordering: AtomicBool::new(false),
            key: Uuid::new_v4().simple().to_string(),
            initial: Mutex::new(Some(Vec::new())),
        }
    }

    pub(crate) fn file(&self) -> &'static str {
        self.file
    }

    pub(crate) fn script(&self) -> String {
        include_str!("bridge.js")
            .replace("__GENT_SHELL_KEY__", &self.key)
            .replace("__GENT_SHELL_FILE__", self.file)
            .replace("__GENT_APPKIT__", &cfg!(target_os = "macos").to_string())
    }

    fn deliver(&self, window: &WebviewWindow, value: Value) {
        if value["visible"] == false {
            self.reordering.store(false, Ordering::Relaxed);
        }
        let mut initial = self.initial.lock().expect("desktop queue lock");
        if let Some(queue) = initial.as_mut() {
            queue.push(value);
        } else {
            self.dispatch(window, &value);
        }
    }

    pub(super) fn take_reordering(&self) -> bool {
        self.reordering.swap(false, Ordering::Relaxed)
    }

    fn dispatch(&self, window: &WebviewWindow, value: &Value) {
        if !window.url().is_ok_and(|url| trusted(&url, self.file)) {
            return;
        }
        let encoded = serde_json::to_string(&value.to_string()).expect("JSON string");
        // A navigation can occur between the URL check and evaluation. Deliver
        // only to the original trusted host page, never a published board.
        let file = self.file;
        if window.eval(format!(
            "if (location.protocol==='tauri:' && location.host==='localhost' && !location.search && (location.pathname==='/{file}' || ('{file}'==='index.html' && location.pathname==='/'))) window.dispatchEvent(new CustomEvent('gent-message',{{detail:JSON.parse({encoded})}}))"
        )).is_err() && !crate::popout::is_window(window.label()) {
            window.app_handle().exit(1);
        }
    }
}

pub(crate) fn trusted(url: &Url, file: &str) -> bool {
    url.scheme() == "tauri"
        && url.host_str() == Some("localhost")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && (url.path().strip_prefix('/') == Some(file)
            || (file == "index.html" && url.path() == "/"))
        && url.query().is_none()
}

// Only the focused main presenter can send a message link to the OS.
// Static About links retain their separate allowlist. Do not interpret
// file paths, custom app schemes or credentials as message destinations.
fn message_link(raw: &str) -> Option<Url> {
    if raw.len() > 8192
        || !raw.starts_with("https://") && !raw.starts_with("http://")
        || raw.contains(['\\', '\n', '\r', '\t'])
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.has_host() && url.username().is_empty() && url.password().is_none() && url.as_str() == raw)
        .then_some(url)
}

fn public_link(url: &str) -> bool {
    if matches!(
        url,
        "https://gent.link"
            | "https://gent.link/"
            | "https://gent.link/support"
            | "https://gent.link/pricing"
    ) {
        return true;
    }
    let Some(path) = url.strip_prefix("https://github.com/sam0x17/gent/") else {
        return false;
    };
    if let Some(sha) = path.strip_prefix("commit/") {
        return sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit());
    }
    path.strip_prefix("releases/tag/v").is_some_and(|version| {
        version.len() <= 128
            && version.starts_with(|c: char| c.is_ascii_digit())
            && version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b))
    })
}

#[tauri::command]
pub(crate) async fn gent_board(
    window: WebviewWindow,
    shell: tauri::State<'_, Shell>,
    key: String,
    value: crate::board::Document,
) -> Result<String, &'static str> {
    let page = shell.authorize(window.label(), window.url().ok().as_ref(), &key)?;
    let scripts = page.protection.scripts().await?;
    if crate::popout::is_window(window.label()) && !shell.popouts.may_prepare(window.label(), &page)
    {
        return Err("Dashboard is no longer available");
    }
    window
        .state::<Boards>()
        .prepare(window.label(), value, scripts)
}

#[cfg(target_os = "linux")]
fn hour_cycle() -> Option<&'static str> {
    use webkit2gtk::gio::{Settings, SettingsSchemaSource, prelude::*};
    let schema = SettingsSchemaSource::default()?.lookup("org.gnome.desktop.interface", true)?;
    if !schema.has_key("clock-format") {
        return None;
    }
    let settings = Settings::new_full(&schema, None::<&webkit2gtk::gio::SettingsBackend>, None);
    let gnome = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .any(|v| v.eq_ignore_ascii_case("gnome") || v.eq_ignore_ascii_case("unity"));
    if !gnome && settings.user_value("clock-format").is_none() {
        return None;
    }
    match settings.string("clock-format").as_str() {
        "12h" => Some("h12"),
        "24h" => Some("h23"),
        _ => None,
    }
}

fn tray_request(mut value: Value) -> Result<Value, &'static str> {
    let op = match value["op"].as_str() {
        Some("dashboard") => "tray_dashboard",
        Some("dashboard_hide") => "tray_dashboard_hide",
        Some("dashboard_collapse") => "tray_dashboard_collapse",
        Some("dashboard_grid") => "tray_dashboard_grid",
        Some("dashboard_grid_span") => "tray_dashboard_grid_span",
        Some("dashboard_move") => "tray_dashboard_move",
        Some("dashboard_click") => "tray_dashboard_click",
        Some("dashboard_refresh") => "tray_dashboard_refresh",
        _ => return Err("Unknown tray dashboard request"),
    };
    value["op"] = op.into();
    Ok(value)
}

#[tauri::command]
pub(crate) fn gent_bridge(
    window: WebviewWindow,
    shell: tauri::State<'_, Shell>,
    key: String,
    action: String,
    value: Value,
) -> Result<Option<String>, &'static str> {
    let page = shell.authorize(window.label(), window.url().ok().as_ref(), &key)?;
    match action.as_str() {
        "ready" => {
            let mut initial = page.initial.lock().expect("desktop queue lock");
            for message in initial.take().unwrap_or_default() {
                page.dispatch(&window, &message);
            }
            if window.label() != MAIN {
                let mode = shell.appearance.lock().expect("desktop appearance").clone();
                page.dispatch(&window, &serde_json::json!({"appearance":mode}));
            }
            Ok(None)
        }
        #[cfg(target_os = "macos")]
        "hour_cycle" => Ok(crate::macos::hour_cycle().map(str::to_owned)),
        #[cfg(target_os = "macos")]
        "notification_access" if window.label() == MAIN => {
            crate::macos::notification_access(
                &window,
                value.as_str().ok_or("Expected a notification action")?,
            )?;
            Ok(None)
        }
        #[cfg(target_os = "linux")]
        "hour_cycle" => Ok(hour_cycle().map(str::to_owned)),
        // Use the responder chain of the focused webview. The shell can
        // request a menu, never a clipboard read or an edit operation.
        #[cfg(target_os = "macos")]
        "edit_menu" => {
            let builder = tauri::menu::MenuBuilder::new(&window);
            let menu = match value.as_str() {
                Some("selection") => builder.copy(),
                Some("readonly") => builder.copy().select_all(),
                Some("password") => builder.paste().select_all(),
                Some("edit") => builder
                    .undo()
                    .redo()
                    .separator()
                    .cut()
                    .copy()
                    .paste()
                    .select_all(),
                _ => return Err("Unknown text menu"),
            };
            menu.build()
                .and_then(|menu| window.popup_menu(&menu))
                .map_err(|_| "Could not show text menu")?;
            Ok(None)
        }
        "open_dashboard" if matches!(window.label(), MAIN | TRAY) => {
            let (agent, fullscreen): (String, bool) =
                serde_json::from_value(value).map_err(|_| "Invalid dashboard window request")?;
            crate::popout::open(&window, &agent, fullscreen, false, None)?;
            Ok(None)
        }
        "displays" if window.label() == MAIN => crate::displays::list(&window).map(Some),
        "open_view" if window.label() == MAIN => {
            let (id, grid, fullscreen, display): (String, bool, bool, Option<usize>) =
                serde_json::from_value(value).map_err(|_| "Invalid dashboard window request")?;
            crate::popout::open(&window, &id, fullscreen, grid, display)?;
            Ok(None)
        }
        "dashboard_fullscreen" => {
            let enabled = value.as_bool().ok_or("Expected a fullscreen state")?;
            crate::dashboard_fullscreen::set(&window, enabled)
                .map_err(|_| "Could not change dashboard fullscreen")?;
            Ok(None)
        }
        "dashboard_reordering" if matches!(window.label(), MAIN | TRAY) => {
            let on = value
                .as_bool()
                .ok_or("Expected a dashboard reorder state")?;
            page.reordering.store(
                on && window.is_visible().unwrap_or(false),
                Ordering::Relaxed,
            );
            Ok(None)
        }
        "show_prepared_tray" if window.label() == TRAY => {
            let request =
                serde_json::from_value(value).map_err(|_| "Invalid dashboard open request")?;
            crate::popup::show_prepared(&window, request);
            Ok(None)
        }
        "retry_tray" if window.label() == TRAY => {
            let request =
                serde_json::from_value(value).map_err(|_| "Invalid dashboard open request")?;
            crate::popup::retry(&window, request);
            Ok(None)
        }
        "close_tray" if window.label() == TRAY => {
            crate::popup::dismiss(window.app_handle());
            Ok(None)
        }
        "open_desktop" if window.label() == TRAY => {
            crate::present(window.app_handle(), None);
            Ok(None)
        }
        "start_tray_move" if window.label() == TRAY => {
            crate::platform::start_move(&window)
                .map_err(|_| "Could not move the dashboard panel")?;
            Ok(None)
        }
        "start_tray_resize" if window.label() == TRAY => {
            let edge = serde_json::from_value(value).map_err(|_| "Invalid resize edge")?;
            crate::platform::start_resize(&window, edge)
                .map_err(|_| "Could not resize the dashboard panel")?;
            Ok(None)
        }
        "resize_tray_by" if window.label() == TRAY => {
            let step: (i32, i32) =
                serde_json::from_value(value).map_err(|_| "Invalid resize step")?;
            match step {
                (16 | -16, 0) | (0, 16 | -16) => {
                    crate::platform::resize_by(&window, step.0, step.1)
                        .map_err(|_| "Could not resize the dashboard panel")?
                }
                _ => return Err("Invalid resize step"),
            }
            Ok(None)
        }
        "send" if window.label() == TRAY => {
            let value = tray_request(value)?;
            protocol::send(value).map(|()| None)
        }
        "send" if crate::popout::is_window(window.label()) => {
            crate::popout::send(&window, value).map(|()| None)
        }
        "seal_entry" | "private_viewer_key" | "open_private_value"
            if window.label() == MAIN
                && window.is_visible().unwrap_or(false)
                && window.is_focused().unwrap_or(false) =>
        {
            match action.as_str() {
                "private_viewer_key" => crate::private_entry::viewer_key(value),
                "open_private_value" => crate::private_entry::open(value),
                _ => crate::private_entry::seal(value),
            }
            .map(Some)
        }
        "send" if window.label() == MAIN => protocol::send(value).map(|()| None),
        "release_board" => {
            window
                .state::<Boards>()
                .release(window.label(), value.as_str().ok_or("Invalid board URL")?);
            Ok(None)
        }
        "open" | "open_message_link" if window.label() == MAIN => {
            let url = value.as_str().ok_or("Unsupported link")?;
            if action == "open_message_link" {
                if !window.is_visible().unwrap_or(false)
                    || !window.is_focused().unwrap_or(false)
                    || message_link(url).is_none()
                {
                    return Err("Open a web link from the active Gent window");
                }
            } else if !public_link(url) {
                return Err("Unsupported public link");
            }
            let opener = if cfg!(target_os = "macos") {
                "/usr/bin/open"
            } else {
                "/usr/bin/xdg-open"
            };
            let mut child = Command::new(opener)
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| "Could not open the link")?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(None)
        }
        _ => Err("Unknown desktop request"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supervisor_commands_require_the_current_shell_window_and_its_key() {
        let shell = Shell::new();
        let fresh = Shell::new();
        let main = Url::parse("tauri://localhost/index.html").unwrap();
        let tray = Url::parse("tauri://localhost/tray.html").unwrap();
        assert!(shell.authorize(TRAY, Some(&tray), &shell.tray.key).is_ok());
        assert!(shell.authorize(TRAY, Some(&tray), &shell.main.key).is_err());
        assert!(shell.authorize(TRAY, Some(&main), &shell.tray.key).is_err());
        assert!(shell.authorize(MAIN, Some(&tray), &shell.main.key).is_err());
        let board = Url::parse("gent-board://localhost/document").unwrap();
        assert!(
            shell
                .authorize("main", Some(&main), &shell.main.key)
                .is_ok()
        );
        assert!(
            shell
                .authorize("main", Some(&main), &fresh.main.key)
                .is_err()
        );
        assert!(
            shell
                .authorize("main", Some(&board), &shell.main.key)
                .is_err()
        );
        assert!(
            shell
                .authorize("other", Some(&main), &shell.main.key)
                .is_err()
        );
        assert!(shell.authorize("main", None, &shell.main.key).is_err());
    }

    #[test]
    fn tray_grid_requests_keep_the_payload_and_receive_the_trusted_route() {
        use serde_json::json;
        for (request, expected) in [
            (
                json!({"op":"dashboard_grid","columns":3,"rows":0}),
                "tray_dashboard_grid",
            ),
            (
                json!({"op":"dashboard_grid_span","agent":"a","span":2}),
                "tray_dashboard_grid_span",
            ),
        ] {
            let mut routed = request.clone();
            routed["op"] = expected.into();
            assert_eq!(tray_request(request).unwrap(), routed);
            assert!(tray_request(routed).is_err());
        }
        assert!(tray_request(json!({"op":"popout_dashboard_grid"})).is_err());
    }

    #[test]
    fn message_destinations_are_canonical_web_urls_without_credentials() {
        for link in [
            "https://example.org/report?a=1&b=two#part",
            "http://sam-drone:8123/",
        ] {
            assert!(message_link(link).is_some());
            assert!(!public_link(link));
        }
        for link in [
            "file:///tmp/demo",
            "tauri://localhost/",
            "data:text/plain,test",
            "javascript:alert(1)",
            "//host/path",
            "https://user:pass@host/",
            "https://host/\n",
            "https:///host/",
            "http://host\\other/",
            "-a",
        ] {
            assert!(message_link(link).is_none(), "{link}");
        }
        assert!(message_link(&format!("https://example.org/{}", "a".repeat(8192))).is_none());
    }

    #[test]
    fn shell_and_external_links_have_separate_destinations() {
        assert!(trusted(
            &Url::parse("tauri://localhost/index.html").unwrap(),
            "index.html"
        ));
        for other in [
            "tauri://other/index.html",
            "tauri://localhost/board",
            "https://gent.link",
        ] {
            assert!(!trusted(&Url::parse(other).unwrap(), "index.html"));
        }
        assert!(public_link(
            "https://github.com/sam0x17/gent/releases/tag/v0.1.8"
        ));
        assert!(public_link("https://gent.link/support"));
        assert!(!public_link("https://gent.link/support?next=elsewhere"));
        assert!(!public_link(
            "https://github.com/sam0x17/gent/releases/tag/v1/other"
        ));
    }
}
