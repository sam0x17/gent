//! Desktop presenter. The Gent supervisor owns all profile, daemon and cluster operations.
mod board;
mod dashboard_fullscreen;
mod displays;
mod fullscreen_native;
#[cfg(target_os = "linux")]
mod linux_notifications;
#[cfg(target_os = "linux")]
mod linux_tray;
mod popout;
mod popup;
#[cfg(target_os = "linux")]
use linux_tray as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "macos")]
mod macos;
mod private_entry;
mod protection;
mod protocol;
mod recipient;
mod shell;
mod tray_sizes;

use board::Boards;
use serde_json::{Value, json};
use shell::Shell;
use std::{
    error::Error,
    io::{self, BufRead},
    path::PathBuf,
};
use tauri::{
    AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    webview::{NewWindowResponse, PermissionResponse},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn present(app: &AppHandle, tab: Option<&str>) {
    popup::dismiss(app);
    if let Some(window) = app.get_webview_window(shell::MAIN) {
        if tab.is_some_and(|tab| tab != "dashboard") {
            dashboard_fullscreen::escape(app, shell::MAIN);
        }
        let hidden = !window.is_visible().unwrap_or(false);
        #[cfg(target_os = "macos")]
        let _ = app.show();
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        let shell = app.state::<Shell>();
        let mut event = json!({"show":true,"visible":true});
        if let Some(tab) = tab.or(hidden.then_some("dashboard")) {
            event["tab"] = tab.into();
        }
        shell.deliver(&window, event);
    }
}

struct ProgressMenu {
    menu: Menu<tauri::Wry>,
    update: MenuItem<tauri::Wry>,
    recovery: MenuItem<tauri::Wry>,
}

impl ProgressMenu {
    fn show(&self, update: bool, label: Option<&str>) -> tauri::Result<()> {
        let item = if update { &self.update } else { &self.recovery };
        let visible = self.menu.get(item.id()).is_some();
        if let Some(label) = label {
            item.set_text(label)?;
            if !visible {
                let index = if !update && self.menu.get(self.update.id()).is_some() {
                    2
                } else {
                    1
                };
                self.menu.insert(item, index)?;
            }
        } else if visible {
            self.menu.remove(item)?;
        }
        #[cfg(target_os = "linux")]
        linux_tray::set_progress(update, label);
        Ok(())
    }
}

struct PrimaryItem(MenuItem<tauri::Wry>);

fn install_tray(app: &tauri::App) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "state", "Checking daemon…", false, None::<&str>)?;
    let update = MenuItem::with_id(app, "update-progress", "Update", false, None::<&str>)?;
    let recovery = MenuItem::with_id(app, "recovery-progress", "Recovery", false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Open Gent Desktop", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Settings…", true, None::<&str>)?;
    let primary = MenuItem::with_id(
        app,
        "primary",
        "Re-establish this node as primary",
        false,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quit Gent Desktop", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(
        app,
        &[&status, &separator, &open, &settings, &primary, &quit],
    )?;
    #[cfg(target_os = "macos")]
    {
        let tray = tauri::tray::TrayIconBuilder::new()
            .icon_templated(tauri::image::Image::from_bytes(include_bytes!(
                // Rasterized from inkling-night.svg with transparent eyes
                // and hat gap. AppKit supplies the current menu bar tint.
                "../icons/inklingTemplate.png"
            ))?)
            .tooltip("Gent Desktop")
            .menu(&menu)
            .build(app)?;
        macos::install_tray(app, &tray)?;
    }
    #[cfg(target_os = "linux")]
    {
        // Linux copies the two slots into its native and D-Bus menus at startup.
        menu.insert(&update, 1)?;
        menu.insert(&recovery, 2)?;
        linux_tray::install(app, &menu)?;
        menu.remove(&update)?;
        menu.remove(&recovery)?;
    }
    app.manage(ProgressMenu {
        menu,
        update,
        recovery,
    });
    app.manage(status);
    app.manage(PrimaryItem(primary));
    Ok(())
}

fn menu_action(app: &AppHandle, id: &str) {
    match id {
        "open" => present(app, None),
        "settings" | "primary" => present(app, Some("settings")),
        "quit" => app.exit(0),
        _ => {}
    }
}

fn receive(app: &AppHandle, mut value: Value) {
    if value["page"] == "center"
        && let Some(appearance) = value["appearance"].as_str()
    {
        app.state::<Shell>().set_appearance(app, appearance);
    }
    if let Some(progress) = value.get("update_progress") {
        let _ = app.state::<ProgressMenu>().show(true, progress.as_str());
    }
    if let Some(sizes) = value.get_mut("tray_sizes") {
        tray_sizes::restore(sizes.take());
        if let Some(dock) = value.get_mut("tray_dock") {
            tray_sizes::restore_dock(dock.take());
        }
        return;
    }
    if value["page"] == "popout_dashboard" {
        popout::receive(app, &value);
        return;
    }
    if value["grids_saved"] == true
        || matches!(value["page"].as_str(), Some("dashboard" | "tray_dashboard"))
    {
        popout::gallery_changed(app, &value);
    }
    if value["visibility_changed"] == true {
        if value["page"] == "dashboard" {
            popup::visibility_changed(app);
        } else if value["page"] == "tray_dashboard"
            && let Some(window) = app.get_webview_window(shell::MAIN)
        {
            app.state::<Shell>()
                .deliver(&window, json!({"dashboard_visibility_changed":true}));
        }
    }
    if value["quit"] == true {
        app.exit(0);
    } else if value["show"] == true {
        present(app, (value["machine"] == true).then_some("settings"));
    } else if value["page"] == "tray_dashboard" {
        popup::receive(app, value);
    } else if let Some(window) = app.get_webview_window(shell::MAIN) {
        #[cfg(target_os = "macos")]
        if let Some(count) = value["dock_badge"].as_u64() {
            let label = match count {
                0 => None,
                1..=99 => Some(count.to_string()),
                _ => Some("99+".into()),
            };
            let _ = window.set_badge_label(label);
            return;
        }
        if let Some(banner) = value.get("notification") {
            #[cfg(target_os = "macos")]
            macos::notify(banner);
            #[cfg(target_os = "linux")]
            linux_notifications::notify(banner);
            return;
        }
        if let Some(status) = value["state"].as_str() {
            let _ = app
                .state::<ProgressMenu>()
                .show(false, value["recovery"].as_str());
            let primary = app.state::<PrimaryItem>();
            let label = value["node"].as_str().map_or_else(
                || "Re-establish this node as primary".into(),
                |name| format!("Re-establish this node as primary for {name}"),
            );
            let enabled = status == "Passive";
            let _ = primary.0.set_text(&label);
            let _ = primary.0.set_enabled(enabled);
            #[cfg(target_os = "linux")]
            linux_tray::set_primary(&label, enabled);
            let item = app.state::<MenuItem<tauri::Wry>>();
            let text = format!("Daemon {}", status.to_lowercase());
            let _ = item.set_text(&text);
            #[cfg(target_os = "linux")]
            linux_tray::set_status(&text);
        }
        app.state::<Shell>().deliver(&window, value);
    }
}

fn read_supervisor(app: AppHandle) {
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let handle = app.clone();
            if app
                .run_on_main_thread(move || receive(&handle, value))
                .is_err()
            {
                return;
            }
        }
        app.exit(0);
    });
}

fn build_window(app: &AppHandle, label: &str) -> tauri::Result<WebviewWindow> {
    let page = app.state::<Shell>();
    let page = page.page(label).expect("desktop window label");
    let file = page.file();
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App(file.into()))
        .visible(false)
        .devtools(false)
        .incognito(true)
        .disable_drag_drop_handler()
        .initialization_script(page.script())
        .on_navigation(move |url| shell::trusted(url, file) || board::navigation(url))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .on_permission_request(|_, _| PermissionResponse::Deny);
    let builder = if label == shell::TRAY {
        // Wry creates a separate ephemeral WebKitGTK context for each private
        // window. Give Tauri a distinct context key so it registers the app,
        // IPC and board URL schemes on the second context too.
        #[cfg(target_os = "linux")]
        let builder = builder.data_directory(app.path().app_cache_dir()?.join("tray-context"));
        builder
            .title("Gent Dashboards")
            .focused(false)
            .accept_first_mouse(true)
            .resizable(cfg!(target_os = "linux"))
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
    } else if popout::is_window(label) {
        // Use the main shell's private WebKitGTK session and its registered
        // URL schemes. A new Tauri data directory per opening would keep a
        // network process alive for every closed viewer.
        #[cfg(target_os = "linux")]
        let builder = builder.with_related_view(protection::main_view()?);
        builder
            .title("Gent Dashboard")
            .inner_size(820., 600.)
            .min_inner_size(320., 240.)
    } else {
        // Leave room for the desktop panels and window decorations on a
        // small display. Wider displays can show both sidebars immediately.
        let (width, height) = app
            .primary_monitor()
            .ok()
            .flatten()
            .map_or((960., 720.), |screen| {
                let size = screen
                    .work_area()
                    .size
                    .to_logical::<f64>(screen.scale_factor());
                (
                    (size.width - 80.).clamp(460., 1440.),
                    (size.height - 96.).clamp(360., 920.),
                )
            });
        builder
            .title("Gent Desktop")
            .inner_size(width, height)
            .min_inner_size(460.0, 360.0)
    };
    let window = builder.build()?;
    if let Err(error) = protection::install(&window, &page.protection)
        .and_then(|()| fullscreen_native::install(&window))
    {
        let _ = window.destroy();
        return Err(error);
    }
    Ok(window)
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--gent-revision" {
        let revision =
            option_env!("GENT_DESKTOP_BUILD_REVISION").ok_or("missing build revision")?;
        println!("{revision}");
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if args.is_empty() || (args.len() == 1 && args[0].as_encoded_bytes().starts_with(b"-psn_")) {
        return macos::launch_unmanaged();
    }
    let [icon, mode, flags @ ..] = args.as_slice() else {
        return Err("expected icon path and desktop mode".into());
    };
    let mode = match mode.to_str() {
        Some("tray") => "tray",
        Some("window") => "window",
        Some("setup") => "setup",
        _ => return Err("unknown desktop mode".into()),
    };
    if !PathBuf::from(icon).is_absolute()
        || flags
            .iter()
            .any(|f| f != "--launch-services" && f != "--notification-diagnostics")
    {
        return Err("invalid desktop launch arguments".into());
    }
    #[cfg(target_os = "macos")]
    let diagnose = flags.iter().any(|f| f == "--notification-diagnostics");
    protocol::start(!flags.is_empty())?;
    let builder = tauri::Builder::default();
    // A regular Dock app started at login should leave the foreground app alone.
    #[cfg(target_os = "macos")]
    let builder = builder.activate_ignoring_other_apps(mode != "tray");
    let app = builder
        .manage(Shell::new())
        .manage(popup::Popup::default())
        .manage(dashboard_fullscreen::Fullscreen::default())
        .on_menu_event(|app, event| menu_action(app, event.id().as_ref()))
        .manage(Boards::default())
        .register_uri_scheme_protocol("gent-board", |ctx, req| {
            ctx.app_handle()
                .state::<Boards>()
                .response(ctx.webview_label(), &req)
        })
        .invoke_handler(tauri::generate_handler![
            shell::gent_bridge,
            shell::gent_board
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Regular);
            let window = build_window(app.handle(), shell::MAIN)?;
            install_tray(app)?;
            #[cfg(target_os = "macos")]
            macos::initialize(diagnose);
            if mode == "tray" {
                app.state::<Shell>()
                    .deliver(&window, json!({"visible":false}));
            } else {
                present(
                    app.handle(),
                    Some(if mode == "setup" {
                        "status"
                    } else {
                        "dashboard"
                    }),
                );
            }
            read_supervisor(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if popout::is_window(window.label()) {
                if matches!(event, WindowEvent::Destroyed) {
                    popout::closed(window.app_handle(), window.label());
                }
            } else if window.label() == shell::TRAY {
                match event {
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        popup::dismiss(window.app_handle());
                    }
                    #[cfg(target_os = "linux")]
                    // WebKit's native select menu takes focus away from the
                    // gallery while the user chooses a grid or card width.
                    WindowEvent::Focused(false)
                        if !window
                            .state::<dashboard_fullscreen::Fullscreen>()
                            .active(shell::TRAY) =>
                    {
                        popup::dismiss(window.app_handle());
                    }
                    _ => {}
                }
            } else if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                dashboard_fullscreen::escape(window.app_handle(), shell::MAIN);
                let _ = window.hide();
                if let Some(webview) = window.get_webview_window("main") {
                    window
                        .state::<Shell>()
                        .deliver(&webview, json!({"visible":false}));
                }
            }
        })
        .build(tauri::generate_context!())?;
    app.run(|_app, _event| {
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = _event {
            present(_app, None);
        }
    });
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Gent Desktop: {error}");
        std::process::exit(1);
    }
}
