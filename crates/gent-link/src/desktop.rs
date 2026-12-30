//! The tray belongs to the graphical login session. The service manager owns the daemon.
use crate::{DaemonCommand, managed_file, service};
#[cfg(not(target_os = "macos"))]
use anyhow::Context;
use anyhow::{Result, bail, ensure};
use clap::{Args, Subcommand};
use gent_daemon::config;
use serde_json::json;
#[cfg(not(target_os = "macos"))]
use std::process::Stdio;
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
};
use tokio::{
    io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, Lines},
    net::UnixDatagram,
    process::Child,
    sync::Mutex,
};
#[cfg(not(target_os = "macos"))]
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

mod about;
mod admin;
mod charts;
mod dock;
#[cfg(target_os = "linux")]
mod linux;
mod login;
mod machine;
mod model;
#[cfg(target_os = "macos")]
mod notification_app;
#[cfg(target_os = "macos")]
pub(crate) use notification_app::repair_installed;
pub(crate) mod notification_delivery;
mod pages;
mod release_channel;
mod shell;
mod stats;
mod tray_sizes;
mod triggers;
#[cfg(target_os = "linux")]
pub(crate) use login::label as desktop_entry_id;
pub(crate) use login::{installed, migrate, previously_configured, removed};

#[derive(Args)]
pub(crate) struct Options {
    /// Start in the tray without opening the window (used at login).
    #[arg(long, hide = true)]
    background: bool,
    #[command(subcommand)]
    command: Option<Action>,
}
#[derive(Subcommand)]
enum Action {
    /// Register the companion for graphical login and start it in this desktop session.
    Enable,
    /// Remove the login entry and quit the companion. The daemon keeps running.
    Disable,
}

pub(crate) async fn execute(
    home: &Path,
    options: Options,
    output: crate::ui::Output,
) -> Result<()> {
    let Some(action) = options.command else {
        return run(home, options.background).await;
    };
    match action {
        Action::Enable => login::enable(home)?,
        Action::Disable => login::disable(home)?,
    }
    output.print(&json!({"start_at_graphical_login": matches!(action, Action::Enable)}))
}

fn socket(home: &Path) -> std::path::PathBuf {
    home.join("desktop.sock")
}

/// Best effort on the existing local socket. Never launch or raise a
/// window. Desktop still reads its own authenticated revision and counts.
pub(crate) async fn inbox_changes(home: &Path, mut changes: tokio::sync::watch::Receiver<()>) {
    while changes.changed().await.is_ok() {
        let _ = signal(home, b"inbox");
    }
}

pub(super) fn signal(home: &Path, bytes: &[u8]) -> Result<bool> {
    // A first-run window lives inside the auth-only area until enrollment finishes.
    if send_signal(&socket(home), bytes)? {
        return Ok(true);
    }
    send_signal(&socket(&home.join("auth/desktop")), bytes)
}

fn send_signal(path: &Path, bytes: &[u8]) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(
            meta.file_type().is_socket(),
            "unexpected file at {}",
            path.display()
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    }
    let channel = std::os::unix::net::UnixDatagram::unbound()?;
    channel.set_nonblocking(true)?;
    match channel.send_to(bytes, path) {
        Ok(_) => Ok(true),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            Ok(false)
        }
        Err(e) => Err(e.into()),
    }
}

fn claim(home: &Path, runtime: &Path, background: bool) -> Result<Option<UnixDatagram>> {
    // Serialize probing and replacing a socket left by a crashed GUI.
    let _lock = managed_file::lock(&runtime.join("desktop-login.lock"))?;
    if background && !login::autostarts(home)? {
        return Ok(None);
    }
    if signal(home, if background { b"present" } else { b"show" })? {
        return Ok(None);
    }
    let path = socket(runtime);
    if fs::symlink_metadata(&path).is_ok() {
        fs::remove_file(&path)?;
    }
    Ok(Some(UnixDatagram::bind(path)?))
}

#[cfg(target_os = "linux")]
async fn frontend(runtime: &Path) -> Result<Command> {
    Ok(Command::new(linux::presenter(runtime).await?))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
async fn frontend(_runtime: &Path) -> Result<Command> {
    bail!("Gent Desktop supports macOS and Linux")
}

fn install_icon(home: &Path) -> Result<std::path::PathBuf> {
    let icon = home.join("desktop-icon.png");
    let tray = home.join("inkling-tray-128.png");
    let about = home.join("inkling.svg");
    for (path, image) in [
        (
            &icon,
            include_bytes!("../branding/inkling-512.png").as_slice(),
        ),
        (
            &tray,
            include_bytes!("../branding/inkling-tray-128.png").as_slice(),
        ),
        (&about, include_bytes!("../branding/inkling.svg").as_slice()),
    ] {
        if fs::read(path).ok().as_deref() != Some(image) {
            config::write_private(path, image)?;
        }
    }
    Ok(icon)
}

async fn run(home: &Path, background: bool) -> Result<()> {
    if !login::graphical_session() {
        if background || signal(home, b"show")? {
            return Ok(());
        }
        bail!("open Gent Desktop from a graphical login session");
    }
    let configured = config::path(home).try_exists()?;
    if background && !configured {
        return Ok(());
    }
    config::private_dir(home)?;
    let runtime = if configured {
        home.to_owned()
    } else {
        let auth = home.join("auth");
        config::private_dir(&auth)?;
        let runtime = auth.join("desktop");
        config::private_dir(&runtime)?;
        runtime
    };
    let Some(channel) = claim(home, &runtime, background)? else {
        return Ok(());
    };
    // Keep the bound socket alive through unlink. Other launchers can reclaim
    // its name only after the socket closes (or after a crash).
    let path = socket(&runtime);
    let bound = fs::symlink_metadata(&path)?;
    let result = supervise(home, &runtime, &channel, background, configured).await;
    if let Ok(current) = fs::symlink_metadata(&path)
        && (bound.dev(), bound.ino()) == (current.dev(), current.ino())
    {
        fs::remove_file(path)?;
    }
    result
}

async fn cluster_status(home: &Path, action: DaemonCommand) -> Result<serde_json::Value> {
    if let Some(choice) = gent_daemon::machine::paused(home)? {
        let mut snapshot = model::snapshot(&json!({"enrolled":true,"node":{"name":choice.name}}));
        snapshot["state"] = "Passive".into();
        snapshot["connection"] = "Open Settings to make this machine active.".into();
        return Ok(snapshot);
    }
    let mut status = service::execute(home, action).await?;
    let enrolled = config::path(home).try_exists()?;
    status["enrolled"] = enrolled.into();
    if status["daemon"]["running"] == true {
        status["service_cluster"] = crate::node_home::inspect(home)
            .is_ok_and(|cfg| cfg.service.is_some())
            .into();
        // Read cached membership only. Opening the overview must not probe peers.
        status["members"] = crate::owner(home, gent_protocol::OwnerOp::Nodes)
            .await
            .unwrap_or_default();
    } else if enrolled && let Ok(cfg) = crate::node_home::inspect(home) {
        status["node"]["name"] = cfg.node.name.into();
        status["cluster"]["name"] = cfg.cluster.name.into();
    }
    Ok(model::snapshot(&status))
}

async fn supervise(
    home: &Path,
    runtime: &Path,
    socket: &UnixDatagram,
    background: bool,
    configured: bool,
) -> Result<()> {
    let icon = install_icon(runtime)?;
    let mode = if background {
        "tray"
    } else if configured {
        "window"
    } else {
        "setup"
    };
    #[cfg(target_os = "macos")]
    let (mut child, mut input, events) =
        notification_app::launch(home, runtime, &icon, mode).await?;
    #[cfg(not(target_os = "macos"))]
    let (mut child, mut input, events) = {
        let mut child = frontend(runtime)
            .await?
            .arg(&icon)
            .arg(mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("cannot start Gent Desktop")?;
        let input = child.stdin.take().unwrap();
        let events = BufReader::new(child.stdout.take().unwrap()).lines();
        (child, input, events)
    };
    match tray_sizes::initial(home) {
        Ok(Some(saved)) => input.write_all(&saved).await?,
        Ok(None) => (),
        Err(error) => eprintln!("Gent Desktop could not load the dashboard window layout: {error}"),
    }
    let input = Mutex::new(input);
    let inbox_changed = tokio::sync::Notify::new();
    // Launch Services and the CLI can raise the existing window while a page
    // request waits for the daemon. Serialize only complete presenter frames.
    tokio::select! {
        result = forward_activations(socket, &input, &inbox_changed) => result?,
        result = dock::watch(home, &input, &inbox_changed), if cfg!(target_os = "macos") => result?,
        result = serve_presenter(home, &icon, &mut child, events, &input) => result?,
    }
    drop(input);
    let status = child.wait().await?;
    ensure!(status.success(), "Gent Desktop exited with {status}");
    Ok(())
}

async fn write_frame(
    input: &Mutex<impl AsyncWrite + Unpin>,
    frame: &[u8],
) -> std::io::Result<bool> {
    match input.lock().await.write_all(frame).await {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(error),
    }
}

async fn forward_activations(
    socket: &UnixDatagram,
    input: &Mutex<impl AsyncWrite + Unpin>,
    inbox_changed: &tokio::sync::Notify,
) -> Result<()> {
    let mut activation = [0; 16];
    loop {
        let size = socket.recv(&mut activation).await?;
        let frame: &[u8] = match &activation[..size] {
            b"inbox" => {
                inbox_changed.notify_one();
                b"{\"page\":\"inbox\",\"changed\":true}\n"
            }
            b"machine" => b"{\"show\":true,\"machine\":true}\n",
            b"show" => b"{\"show\":true}\n",
            b"quit" => b"{\"quit\":true}\n",
            _ => continue,
        };
        if !write_frame(input, frame).await? {
            return Ok(());
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn inbox_change_refreshes_the_badge_and_feed_without_raising_the_window() -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let home = tempfile::tempdir()?;
    let socket = UnixDatagram::bind(socket(home.path()))?;
    let (tx, rx) = tokio::sync::watch::channel(());
    let (sink, source) = tokio::io::duplex(256);
    let writer = Mutex::new(sink);
    let changed = tokio::sync::Notify::new();
    let check = async {
        tx.send_replace(());
        let mut lines = BufReader::new(source).lines();
        let line = lines.next_line().await?.unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line)?,
            json!({"page":"inbox","changed":true})
        );
        changed.notified().await;
        Ok(())
    };
    tokio::select! {
        _ = inbox_changes(home.path(), rx) => bail!("change listener stopped"),
        _ = forward_activations(&socket, &writer, &changed) => bail!("presenter stopped"),
        result = tokio::time::timeout(std::time::Duration::from_secs(1), check) => result?,
    }
}

async fn serve_presenter(
    home: &Path,
    _icon: &Path,
    child: &mut Child,
    mut events: Lines<impl AsyncBufRead + Unpin>,
    input: &Mutex<impl AsyncWrite + Unpin>,
) -> Result<()> {
    let inbox = crate::human::client::Client::new(home);
    let mut inbox_jobs = tokio::task::JoinSet::new();
    let mut pages = pages::Pages::default();
    let mut about = about::Cache::default();
    let mut about_jobs = tokio::task::JoinSet::new();
    let mut update_jobs = tokio::task::JoinSet::new();
    let (destination, mut deliveries) = notification_delivery::channel();
    #[cfg(target_os = "macos")]
    let watch = crate::auth::notifications::desktop_loop(home, &destination);
    #[cfg(not(target_os = "macos"))]
    let watch = crate::auth::notifications::desktop_loop(home, _icon);
    tokio::pin!(watch);
    let mut jobs = tokio::task::JoinSet::new();
    let node_reviews = admin::NodeReviews::default();
    let mut progress_page = "nodes";
    let (_, mut progress) = crate::web::suspension::Progress::channel();
    let mut channel_jobs = tokio::task::JoinSet::new();
    let mut stats_jobs = tokio::task::JoinSet::new();
    let shell_watch = shell::watch(home, &destination);
    tokio::pin!(shell_watch);
    let mut shell_jobs = tokio::task::JoinSet::new();
    let mut trigger_jobs = tokio::task::JoinSet::new();
    let mut update_timer = tokio::time::interval(std::time::Duration::from_secs(3));
    update_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_update = None;
    let mut relay_status_jobs = tokio::task::JoinSet::new();
    loop {
        let message = tokio::select! {
            banner = deliveries.next() => {
                #[cfg(target_os = "linux")]
                let banner = {
                    let mut packet = banner;
                    packet["notification"]["icon"] = json!(_icon);
                    packet["notification"]["desktop_entry"] = json!(desktop_entry_id(home));
                    packet
                };
                banner
            },
            Some(result) = inbox_jobs.join_next() => result?,
            _=&mut watch=>anyhow::bail!("account notification watch stopped"),
            Some(result) = jobs.join_next() => result?,
            Ok(()) = progress.changed(), if !jobs.is_empty() => {
                json!({"page":progress_page,"progress":progress.borrow_and_update().as_str()})
            },
            Some(result) = channel_jobs.join_next() => result?,
            Some(result) = stats_jobs.join_next() => result?,
            _=&mut shell_watch=>anyhow::bail!("shell notification watch stopped"),
            Some(result)=shell_jobs.join_next()=>result?,
            Some(result) = trigger_jobs.join_next() => result?,
            Some(result) = update_jobs.join_next() => result?,
            _ = update_timer.tick() => {
                let progress = crate::update::progress();
                if progress == last_update { continue; }
                last_update = progress;
                json!({"update_progress":last_update})
            },
            Some(result) = relay_status_jobs.join_next() => result?,
            Some(result) = about_jobs.join_next() => {
                let (cache, page) = result?;
                about = cache;
                page
            },
            line = async {
                // Drain a resize committed just before Quit. On macOS, open -W also
                // wakes us when kqueue misses the last writer closing the FIFO.
                tokio::select! {
                    biased;
                    line = events.next_line() => line,
                    _ = child.wait() => Ok(None),
                }
            } => {
                let Some(line) = line? else { break };
                if deliveries.receive(&line) { continue; }
                if line.starts_with('{') {
                    if let Ok(request) = serde_json::from_str::<tray_sizes::Request>(&line) {
                        if let Err(error) = request.save(home) {
                            eprintln!("Gent Desktop could not save the dashboard window layout: {error}");
                        }
                        continue;
                    }
                    if let Ok(request) = serde_json::from_str::<stats::Request>(&line) {
                        // A live refresh may wait for peer reports. Keep daemon controls responsive.
                        if stats_jobs.is_empty() {
                            let home = home.to_owned();
                            stats_jobs.spawn(async move { request.respond(&home).await });
                        }
                        continue;
                    }
                    if let Ok(crate::human::client::Envelope::Human{ticket,request})=serde_json::from_str(&line) {
                        if request.has_capacity(inbox_jobs.len()) {
                            let client=inbox.clone();
                            let dest=destination.clone();
                            let home=home.to_owned();
                            inbox_jobs.spawn(async move {
                                if let crate::human::client::Request::Notice{message_id,title,body}=request {
                                    let result=dest.inbox(&home,message_id,&title,body).await;
                                    return if result.is_ok(){json!({"page":"inbox","ticket":ticket,"result":true})}else{json!({"page":"inbox","ticket":ticket,"error":"Notifications unavailable"})}
                                }
                                client.respond(ticket,request).await
                            });
                            continue
                        }
                        json!({"page":"inbox","ticket":ticket,"error":"Inbox busy. Try again."})
                    } else if let Ok(request) = serde_json::from_str::<machine::Request>(&line) {
                        request.respond(home)
                    } else if let Ok(request)=serde_json::from_str::<shell::Request>(&line){
                        if shell_jobs.is_empty(){
                            let home=home.to_owned();
                            shell_jobs.spawn(async move{request.respond(&home).await});
                            continue
                        }
                        json!({"page":"tunnel_permissions","error":"A shell permission change is in progress."})
                    } else if let Ok(request) = serde_json::from_str::<triggers::Request>(&line) {
                        if trigger_jobs.is_empty() {
                            let home = home.to_owned();
                            trigger_jobs.spawn(async move { request.respond(&home).await });
                            continue;
                        }
                        json!({"page":"triggers","error":"A trigger request is in progress."})
                    } else if let Ok(request) = serde_json::from_str::<release_channel::Request>(&line) {
                        if channel_jobs.is_empty() {
                            let home = home.to_owned();
                            channel_jobs.spawn(async move { request.respond(&home).await });
                            continue;
                        }
                        json!({"page":"release_channel","notice":"A channel request is in progress."})
                    } else if let Ok(request) = serde_json::from_str::<about::updates::Request>(&line) {
                        // An update can take minutes. Keep other Desktop operations available.
                        if update_jobs.is_empty() {
                            let home = home.to_owned();
                            update_jobs.spawn(async move { request.respond(&home).await });
                        }
                        continue;
                    } else if let Ok(about::Request::About) = serde_json::from_str(&line) {
                        if about_jobs.is_empty() {
                            about_jobs.spawn(std::mem::take(&mut about).load());
                        }
                        continue;
                    } else if let Ok(admin_request) = serde_json::from_str(&line) {
                        match admin_request {
                            admin::Request::Manage { action } => {
                                if jobs.is_empty() {
                                    let home = home.to_owned();
                                    let review = node_reviews.clone();
                                    // Each job owns one coalesced step. After completion we stop
                                    // reading it and give the next job a fresh channel.
                                    let (reporter, updates) = crate::web::suspension::Progress::channel();
                                    progress_page=action.page();
                                    progress = updates;
                                    jobs.spawn(async move { action.respond(&home, &review, &reporter).await });
                                    continue;
                                }
                                action.error("Another desktop operation is in progress")
                            }
                            admin::Request::NodeSuspensionStatus => {
                                if relay_status_jobs.is_empty() {
                                    let home = home.to_owned();
                                    relay_status_jobs.spawn(async move { admin::relay_status(&home).await });
                                }
                                continue;
                            }
                        }
                    } else {
                        pages.respond(home, &line).await
                    }
                } else {
                    let action = match line.as_str() {
                        "refresh" => DaemonCommand::Status,
                        "start" => DaemonCommand::Start,
                        "stop" => DaemonCommand::Stop,
                        "restart" => DaemonCommand::Restart,
                        _ => continue,
                    };
                    cluster_status(home, action).await.unwrap_or_else(|e| json!({"error":format!("{e:#}")}))
                }
            }
        };
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(b'\n');
        if !write_frame(input, &bytes).await? {
            break;
        }
    }
    Ok(())
}
