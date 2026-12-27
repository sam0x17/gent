//! Native runtime observations and owner-invoked startup. Hosts retain
//! lifecycle ownership. Live inspection never starts or resumes a session.
mod claude;
mod codex;
pub(in crate::integration) use claude::fresh as fresh_claude;
pub(super) use claude::recovery as claude_recovery;
pub(super) use codex::connect_or_start;
pub(crate) use codex::endpoint_absent;
pub(super) mod process;
use super::{Host, install};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(clap::Args)]
pub struct Args {
    pub host: Host,
    /// Exact native session UUID, required for Claude background sessions.
    pub session_id: Option<String>,
    /// Host configuration directory (CODEX_HOME or CLAUDE_CONFIG_DIR).
    #[arg(long)]
    pub config_dir: Option<PathBuf>,
    /// Native host executable.
    #[arg(long)]
    pub host_binary: Option<PathBuf>,
}

async fn probe(socket: &Path) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(3), crate::wake::codex::inspect(socket))
        .await
        .context("Codex did not respond to the live probe")?
}

pub(crate) fn terminal_profile<'a>(home: &Path, socket: &'a Path) -> Result<&'a Path> {
    let directory = socket
        .parent()
        .and_then(Path::parent)
        .context("missing Codex profile")?;
    let (_, expected) = install::codex_runtime_target(home, Some(directory.into()), true)?;
    ensure!(
        expected == socket,
        "standalone chat requires its managed default socket"
    );
    Ok(directory)
}

/// A registered terminal that has incoming work may repair only its installed
/// default endpoint. Custom sockets continue to be managed by their owner.
pub(crate) async fn ensure_terminal_endpoint(
    home: &Path,
    socket: &Path,
    binary: &Path,
) -> Result<()> {
    let directory = terminal_profile(home, socket)?;
    let verify = || terminal_profile(home, socket).map(|_| ());
    connect_or_start(
        directory,
        socket,
        Some(binary),
        || std::future::ready(verify()),
        || probe(socket),
    )
    .await?;
    verify()
}

pub(crate) async fn status(
    home: &Path,
    host: Host,
    directory: Option<PathBuf>,
    binary: Option<&Path>,
) -> Result<Value> {
    if host == Host::Quip {
        return quip_status(home, directory, binary).await;
    }
    if host == Host::ClaudeCode {
        return claude::status(
            home,
            directory,
            binary.unwrap_or_else(|| Path::new("claude")),
        )
        .await;
    }
    ensure!(
        binary.is_none(),
        "--host-binary applies to live Claude inspection; Codex uses its installed socket"
    );
    let mut status = install::status(home, Some(host), directory.clone())?;
    if matches!(
        status["vscode"]["transport"].as_str(),
        Some("provider_switcher" | "window_server")
    ) {
        status["runtime"] = json!({"connected":null,"scope":"per_window",
            "detail":"Each VS Code window owns its native server. The CLI socket does not measure editor connectivity. Call a Gent tool in the intended chat and verify delivery with gent wake."});
        return Ok(status);
    }
    let result = async {
        let (_, socket) = install::codex_runtime_target(home, directory, false)?;
        probe(&socket).await
    }
    .await;
    status["runtime"] =
        result.unwrap_or_else(|e| json!({"connected":false,"error":format!("{e:#}")}));
    Ok(status)
}

/// Ask for metadata for the authenticated session only. A missing daemon,
/// unnamed or archived chat can fall back to Gent's stable display label.
pub(super) async fn quip_title(
    chat: &super::quip::Chat,
    timeout: Duration,
) -> Result<Option<String>> {
    let binary = super::executable::resolve(Host::Quip)?;
    let mut command = tokio::process::Command::new(binary);
    command
        .env_clear()
        .current_dir("/")
        .arg("--state-dir")
        .arg(&chat.profile.state)
        .arg("--config-dir")
        .arg(&chat.profile.config)
        .arg("session")
        .arg("show")
        .arg(&chat.session);
    let output = process::output(command, timeout, 16384).await?;
    ensure!(output.status.success(), "Quip session metadata unavailable");
    let reply: Value = serde_json::from_slice(&output.stdout)?;
    let session = &reply["data"];
    ensure!(
        reply["type"] == "session" && session["id"] == chat.session && session["archived"] == false,
        "Quip session metadata did not match the live chat"
    );
    Ok(super::naming::title(&session["name"]))
}

async fn quip_status(
    home: &Path,
    directory: Option<PathBuf>,
    binary: Option<&Path>,
) -> Result<Value> {
    let inspect = || install::status(home, Some(Host::Quip), directory.clone());
    let mut status = crate::managed_file::retry_read(inspect).await?;
    let result = async {
        ensure!(
            matches!(
                status["state"].as_str(),
                Some("configured" | "approval_required")
            ) && status["current_home"] == true,
            "live inspection requires the managed Quip installation for this Gent node"
        );
        let settings = status["server_config"]
            .as_str()
            .context("missing Quip settings path")?;
        let config = Path::new(settings)
            .parent()
            .context("missing Quip config directory")?;
        let binary = super::executable::selected(Host::Quip, binary)?;
        let profile = quip_profile(&binary, config).await?;
        let live = tokio::time::timeout(
            Duration::from_secs(5),
            super::discovery::quip::probe(&binary, &profile),
        )
        .await
        .context("Quip daemon inspection timed out")??;
        ensure!(
            crate::managed_file::retry_read(inspect).await? == status,
            "Quip installation changed during inspection"
        );
        Ok::<_, anyhow::Error>(live)
    }
    .await;
    status["runtime"] =
        result.unwrap_or_else(|e| json!({"inspected":false, "error":e.to_string()}));
    Ok(status)
}

pub(super) async fn quip_profile(binary: &Path, config: &Path) -> Result<super::quip::Profile> {
    let mut command = tokio::process::Command::new(binary);
    command.env_clear();
    if let Some(home) = std::env::var_os("HOME") {
        command.env("HOME", home);
    }
    // An install record pins settings.toml only. Resolve Quip's native default
    // pair together, or give Quip both directories when the owner supplies state.
    let state = std::env::var_os("QUIP_HOME")
        .or_else(|| std::env::var_os("STRAPON_HOME"))
        .map(PathBuf::from);
    if let Some(state) = &state {
        ensure!(state.is_absolute(), "Quip state directory must be absolute");
        command
            .arg("--state-dir")
            .arg(state)
            .arg("--config-dir")
            .arg(config);
    }
    command.arg("path");
    let paths = process::output(command, Duration::from_secs(3), 16384).await?;
    ensure!(
        paths.status.success(),
        "Quip could not resolve the selected profile"
    );
    let profile: super::quip::Profile = serde_json::from_slice(&paths.stdout)
        .map_err(|_| anyhow::anyhow!("invalid Quip profile response"))?;
    ensure!(
        profile.config == config,
        "custom Quip profile needs its state directory; set QUIP_HOME for this command"
    );
    ensure!(
        profile.state.is_absolute() && profile.config.is_absolute(),
        "Quip did not report absolute profile directories"
    );
    if let Some(state) = state {
        ensure!(
            std::fs::canonicalize(state).context("Quip state directory unavailable")?
                == profile.state,
            "Quip reported a different state directory"
        );
    }
    Ok(profile)
}

pub(crate) async fn start(home: &Path, args: Args) -> Result<Value> {
    ensure!(
        args.host != Host::Quip,
        "Quip manages its own daemon and session lifecycle"
    );
    if args.host == Host::ClaudeCode {
        return claude::start(home, args).await;
    }
    ensure!(
        args.session_id.is_none(),
        "Codex startup takes no session ID; use native Codex resume after startup"
    );
    let (directory, socket) = install::codex_runtime_target(home, args.config_dir, true)?;
    let verify = || {
        let current = install::codex_runtime_target(home, Some(directory.clone()), true)?;
        ensure!(
            current.0 == directory && current.1 == socket,
            "Codex integration changed during startup"
        );
        Ok(())
    };
    let (runtime, started) = connect_or_start(
        &directory,
        &socket,
        args.host_binary.as_deref(),
        || std::future::ready(verify()),
        || probe(&socket),
    )
    .await?;
    verify()?;
    let (binary, native) = match started {
        Some((binary, native)) => (binary, Some(native)),
        None => (args.host_binary.unwrap_or_else(|| "codex".into()), None),
    };
    let action = if native.as_ref().is_some_and(|n| n.status == "started") {
        "started"
    } else {
        "already_running"
    };
    let mut status = install::status(home, Some(Host::Codex), Some(directory.clone()))?;
    status["action"] = action.into();
    status["runtime"] = runtime;
    status["native_start"] = json!(native);
    status["launch"] =
        json!({"command":binary,"args":["--remote","unix://"],"env":{"CODEX_HOME":directory}});
    status["next"] = "Open Codex with --remote unix:// using the displayed CODEX_HOME. Resume an existing conversation explicitly if needed.".into();
    Ok(status)
}

#[cfg(test)]
mod tests;
pub(super) use claude::discovery as claude_discovery;
