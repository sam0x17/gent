//! Cold startup coordination for callers of the native Codex daemon.
use super::install;
use crate::integration::{executable, vscode::LAUNCHER_NAME};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::integration) struct NativeStart {
    pub(super) status: String,
    socket_path: PathBuf,
    app_server_version: Option<String>,
}

pub(crate) fn endpoint_absent(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused))
    })
}

pub(super) async fn launch(binary: &Path, directory: &Path, socket: &Path) -> Result<NativeStart> {
    let mut command = Command::new(binary);
    command
        .args(["app-server", "daemon", "start"])
        .env("CODEX_HOME", directory);
    let output = super::process::output(command, Duration::from_secs(60), 64 * 1024)
        .await
        .context(
            "Codex startup failed; inspect gent integration status codex --live before retrying",
        )?;
    ensure!(
        output.status.success(),
        "Codex startup failed: {}",
        String::from_utf8_lossy(&output.stderr)
            .chars()
            .take(4096)
            .collect::<String>()
            .trim()
    );
    let value: NativeStart =
        serde_json::from_slice(&output.stdout).context("invalid Codex startup result")?;
    ensure!(
        matches!(value.status.as_str(), "started" | "alreadyRunning"),
        "unexpected Codex startup state"
    );
    ensure!(
        value.socket_path == socket,
        "Codex started with an unexpected socket; inspect codex app-server daemon version"
    );
    Ok(value)
}

pub(in crate::integration) async fn connect_or_start<T, V, C>(
    directory: &Path,
    socket: &Path,
    host_binary: Option<&Path>,
    verify: impl Fn() -> V,
    connect: impl Fn() -> C,
) -> Result<(T, Option<(PathBuf, NativeStart)>)>
where
    V: Future<Output = Result<()>>,
    C: Future<Output = Result<T>>,
{
    // The CLI probes native readiness. IDE connections leave initialization to the editor.
    match connect().await {
        Ok(host) => return Ok((host, None)),
        Err(error) if endpoint_absent(&error) => (),
        Err(error) => return Err(error).context("existing Codex endpoint could not be verified"),
    }
    let _guard = install::lock_codex_start(directory).await?;
    verify().await?;
    match connect().await {
        Ok(host) => return Ok((host, None)),
        Err(error) if endpoint_absent(&error) => (),
        Err(error) => return Err(error).context("existing Codex endpoint could not be verified"),
    }
    check_directories(directory, socket)?;
    let selected = executable::selected_codex(directory, host_binary)?;
    let binary = fs::canonicalize(&selected)?;
    ensure!(
        binary != fs::canonicalize(std::env::current_exe()?)?
            && !fs::canonicalize(directory.join(LAUNCHER_NAME)).is_ok_and(|path| path == binary),
        "select the native Codex executable for shared daemon startup"
    );
    let native = launch(&binary, directory, socket).await?;
    let host = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match connect().await {
                Err(error) if endpoint_absent(&error) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                result => return result,
            }
        }
    })
    .await
    .context("timed out connecting to the started Codex daemon")??;
    Ok((host, Some((selected, native))))
}

fn check_directories(directory: &Path, socket: &Path) -> Result<()> {
    // A missing socket bypasses the normal connection-time ownership checks.
    // Let Codex create its rendezvous, but never launch through a redirected
    // or writable control directory.
    let profile = fs::symlink_metadata(directory)?;
    ensure!(
        profile.is_dir() && crate::managed_file::owned_not_world_writable(&profile),
        "unsafe Codex configuration directory"
    );
    let parent = socket.parent().context("missing Codex control directory")?;
    match fs::symlink_metadata(parent) {
        Ok(meta) => ensure!(
            meta.is_dir()
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.mode() & 0o022 == 0,
            "unsafe Codex control directory"
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
