//! IDE framing transport, with a shared-server route and a provider wrapper.
//! The IDE sends every protocol request, including initialization and approvals.
//! The transport never alters fields, reconnects or replays partial messages.
use super::{install, runtime, shell_arg};
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

pub(crate) mod wrapped;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Target {
    Shared { socket: PathBuf, default: bool },
    Window(PathBuf),
    ProviderSwitcher,
}

pub(super) const LAUNCHER_NAME: &str = "gent-vscode-codex";
const LIMIT: usize = 8 * 1024 * 1024;
// Recognize the tested extension invocation. The already-running native server
// owns its configuration; these process flags are not reapplied by this bridge.
const INVOCATION: &[&str] = &[
    "-c",
    "features.code_mode_host=true",
    "-c",
    "features.windows_sandbox_service=true",
    "app-server",
    "--analytics-default-enabled",
];

#[derive(clap::Args)]
pub struct Args {
    #[arg(long)]
    pub config_dir: PathBuf,
    #[arg(long)]
    pub installation_id: String,
    #[arg(last = true)]
    pub invocation: Vec<OsString>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Installation {
    pub version: u8,
    pub id: String,
    pub settings: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_switcher: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_host: Option<PathBuf>,
}
impl Installation {
    pub fn new(settings: PathBuf) -> Self {
        Self {
            version: 1,
            id: uuid::Uuid::new_v4().to_string(),
            settings,
            provider_switcher: None,
            window_host: None,
        }
    }
    pub fn select(settings: PathBuf) -> Result<Self> {
        let snapshot = crate::managed_file::Snapshot::read(&settings)?;
        let doc = install::document::VscodeDocument::parse(snapshot.text.as_deref())?;
        let mut selected = Self::new(settings);
        if let Some(path) = doc
            .entry
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .map(Path::new)
            .filter(|path| path.ends_with("durosoft.ai-provider-switcher/codex/codex-shim"))
        {
            ensure!(
                path.is_absolute(),
                "AI Provider Switcher shim must be an absolute path"
            );
            let marker =
                crate::managed_file::Snapshot::read(&path.with_file_name("app-server-wrapper-v1"))?;
            ensure!(
                marker.text.as_deref() == Some("ai-provider-switcher/app-server-wrapper/v1\n"),
                "AI Provider Switcher owns chatgpt.cliExecutable; install its app-server-wrapper compatible version and reload VS Code before retrying Gent installation"
            );
            selected.version = 2;
            selected.provider_switcher = Some(path.into());
        }
        snapshot.verify()?;
        Ok(selected)
    }
    pub fn validate(&self) -> Result<()> {
        let id = uuid::Uuid::parse_str(&self.id)?;
        let valid_route = match (self.version, &self.provider_switcher, &self.window_host) {
            (1, None, None) | (3, None, Some(_)) => true,
            (2, Some(path), None) => {
                path.ends_with("durosoft.ai-provider-switcher/codex/codex-shim")
            }
            _ => false,
        };
        ensure!(
            valid_route && !id.is_nil() && id.to_string() == self.id,
            "unsupported Codex IDE installation"
        );
        for path in std::iter::once(&self.settings)
            .chain(&self.provider_switcher)
            .chain(&self.window_host)
        {
            ensure!(
                path.is_absolute()
                    && path
                        .to_str()
                        .is_some_and(|s| !s.chars().any(char::is_control)),
                "invalid Codex IDE installation path"
            );
        }
        Ok(())
    }
    pub fn select_window_host(
        &mut self,
        path: Option<PathBuf>,
        gent: &Path,
        launcher: &Path,
    ) -> Result<()> {
        if let Some(path) = &path {
            ensure!(
                self.provider_switcher.is_none(),
                "AI Provider Switcher already selects the per-window Codex executable"
            );
            ensure!(
                path.is_absolute(),
                "--vscode-window-host requires an absolute executable path"
            );
            super::executable::selected(super::Host::Codex, Some(path))?;
            let resolved = std::fs::canonicalize(path)?;
            ensure!(
                resolved != gent && !launcher.canonicalize().is_ok_and(|p| p == resolved),
                "select the native Codex executable for --vscode-window-host"
            );
        }
        if self.window_host != path {
            self.window_host = path;
            self.version = if self.window_host.is_some() { 3 } else { 1 };
            self.id = uuid::Uuid::new_v4().to_string();
        }
        Ok(())
    }
    pub fn transport(&self) -> &'static str {
        if self.provider_switcher.is_some() {
            "provider_switcher"
        } else if self.window_host.is_some() {
            "window_server"
        } else {
            "shared_server"
        }
    }
    pub fn launcher(&self, home: &Path, binary: &Path, directory: &Path) -> Result<String> {
        self.validate()?;
        let parts = [
            binary.to_str().context("invalid Gent executable")?,
            "--home",
            home.to_str().context("invalid Gent home")?,
            "integration",
            if self.provider_switcher.is_some() {
                "codex-wrapper"
            } else {
                "codex-ide"
            },
            "--config-dir",
            directory.to_str().context("invalid Codex directory")?,
            "--installation-id",
            &self.id,
            "--",
        ];
        Ok(format!(
            "#!/bin/sh\n# Gent-managed Codex IDE transport v1\nexec {} \"$@\"\n",
            parts.map(shell_arg).join(" ")
        ))
    }
}

pub(super) fn settings_path(explicit: Option<PathBuf>) -> Result<PathBuf> {
    let path = if let Some(path) = explicit {
        path
    } else {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("cannot locate VS Code settings; pass --vscode-settings")?;
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/Code/User/settings.json")
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"))
                .join("Code/User/settings.json")
        }
    };
    crate::managed_file::normalize(&path)
}

pub(crate) async fn execute(home: &Path, args: Args) -> Result<()> {
    ensure!(
        args.invocation
            .iter()
            .map(|s| s.to_str())
            .eq(INVOCATION.iter().map(|s| Some(*s))),
        "unsupported Codex IDE invocation; inspect the installed extension version before updating Gent"
    );
    let target = || install::codex_ide_target(home, &args.config_dir, &args.installation_id);
    let selected = target().await?;
    let verify = || async {
        ensure!(
            target().await? == selected,
            "Codex IDE installation changed during startup"
        );
        Ok(())
    };
    let host = match &selected {
        Target::Shared { socket, default } => {
            let connect = || crate::wake::codex::connect_socket(socket, LIMIT);
            let host = if *default {
                runtime::connect_or_start(&args.config_dir, socket, None, &verify, connect)
                    .await?
                    .0
            } else {
                connect().await.context(
                    "cannot connect to the custom Codex socket; start its server separately",
                )?
            };
            verify().await?;
            host
        }
        Target::ProviderSwitcher => {
            anyhow::bail!("Codex transport mode changed; reload the editor")
        }
        Target::Window(path) => {
            // Resolve the selected release once per window. An updater may move
            // the symlink while the child is starting or serving a turn.
            let executable = std::fs::canonicalize(path)
                .context("cannot resolve the selected Codex window host")?;
            ensure!(
                executable != std::fs::canonicalize(args.config_dir.join(LAUNCHER_NAME))?,
                "the window host cannot be the Gent IDE launcher"
            );
            let mut invocation = vec![executable.into_os_string()];
            invocation.extend_from_slice(&args.invocation);
            return wrapped::run(home, &args.config_dir, &invocation, verify).await;
        }
    };
    transport(
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
        host,
    )
    .await
}

async fn transport(
    input: impl AsyncBufRead + Unpin,
    output: impl AsyncWrite + Unpin,
    host: WebSocketStream<UnixStream>,
) -> Result<()> {
    let (mut sink, mut source) = host.split();
    let upstream = async {
        let mut input = input;
        let mut bytes = Vec::new();
        loop {
            let available = input.fill_buf().await?;
            if available.is_empty() {
                ensure!(bytes.is_empty(), "incomplete Codex IDE input at EOF");
                return Ok::<_, anyhow::Error>(());
            }
            let count = available
                .iter()
                .position(|b| *b == b'\n')
                .map_or(available.len(), |i| i + 1);
            ensure!(
                bytes.len() + count <= LIMIT,
                "Codex IDE input exceeds frame limit"
            );
            bytes.extend_from_slice(&available[..count]);
            input.consume(count);
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
                let text = std::str::from_utf8(&bytes).context("Codex IDE input is not UTF-8")?;
                // Check validity without logging content or reserializing it.
                ensure!(
                    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|v| v.is_object()),
                    "invalid Codex IDE JSON message"
                );
                sink.send(Message::Text(text.to_owned().into())).await?;
                bytes.clear();
            }
        }
    };
    let downstream = async {
        let mut output = output;
        while let Some(frame) = source.next().await {
            match frame? {
                Message::Text(text) => {
                    ensure!(
                        !text.contains(['\n', '\r'])
                            && serde_json::from_str::<serde_json::Value>(&text)
                                .is_ok_and(|v| v.is_object()),
                        "invalid Codex IDE server message"
                    );
                    output.write_all(text.as_bytes()).await?;
                    output.write_all(b"\n").await?;
                    output.flush().await?;
                }
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => {}
                _ => anyhow::bail!("unexpected Codex IDE server frame"),
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! { result = upstream => result, result = downstream => result }
}

#[cfg(test)]
mod tests;
