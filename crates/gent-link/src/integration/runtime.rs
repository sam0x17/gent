//! Native runtime observations and owner-invoked startup. Hosts retain
//! lifecycle ownership; inspecting Claude never starts or resumes a session.
mod claude;
mod codex;
pub(in crate::integration) use claude::fresh as fresh_claude;
pub(super) use claude::recovery as claude_recovery;
pub(super) use codex::connect_or_start;
pub(crate) use codex::endpoint_absent;
mod process;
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
    /// Host executable (defaults to codex or claude).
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

pub(crate) async fn start(home: &Path, args: Args) -> Result<Value> {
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
