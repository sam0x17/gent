//! Claude's background launcher allocates its own short handle. Confirm the
//! corresponding new full UUID using the same managed profile's native inventory.
mod policy;
mod receipt;
use super::*;
use crate::integration::{claude_binding, refresh, scheduled_spawn::Launch};
use gent_daemon::config;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub(in crate::integration) struct Chat {
    binary: PathBuf,
    target: install::ClaudeRuntime,
    cwd: PathBuf,
    previous: BTreeSet<String>,
    policy: policy::Policy,
}

async fn inventory(
    binary: &Path,
    target: &install::ClaudeRuntime,
) -> Result<Vec<sessions::Session>> {
    let mut command = automatic_command(binary, target)?;
    command.args(["agents", "--json", "--all"]);
    let output = process::output(command, Duration::from_secs(10), OUTPUT_LIMIT).await?;
    ensure!(output.status.success(), "Claude inventory unavailable");
    sessions::parse(&output.stdout)
}

pub(in crate::integration) async fn prepare(
    home: &Path,
    cfg: &config::Config,
    binary: &Path,
    agent: &str,
    tag: &str,
) -> Result<Chat, &'static str> {
    let mut found = None;
    let mut unavailable = false;
    for directory in
        refresh::claude_directories(home).map_err(|_| "Managed Claude profile unavailable.")?
    {
        let Ok(target) = start::pinned(home, &directory).await else {
            continue;
        };
        let rows = match inventory(binary, &target).await {
            Ok(rows) => rows,
            Err(_) => {
                unavailable = true;
                continue;
            }
        };
        let mut parent = None;
        for row in &rows {
            let Some(session) = &row.session_id else {
                continue;
            };
            let Ok(Some(key)) = claude_binding::credential(home, cfg, session) else {
                continue;
            };
            if gent_daemon::store::wake_binding_tag(&format!(
                "{:x}",
                Sha256::digest(key.as_bytes())
            )) != tag
            {
                continue;
            }
            let bound = start::binding(home, session)
                .await
                .map_err(|_| "Managed Claude binding unavailable.")?;
            if bound.agent != agent {
                return Err("Managed Claude binding changed.");
            }
            if !row.cwd.is_dir() {
                return Err("Native parent working directory unavailable.");
            }
            if parent.replace((row.cwd.clone(), session.clone())).is_some() || found.is_some() {
                return Err("Native parent matches multiple managed sessions.");
            }
        }
        if let Some((cwd, session)) = parent {
            let policy = policy::Policy::read(&directory, &session, &cwd)
                .map_err(|_| "Native Claude parent permission restrictions unavailable.")?;
            let check = start::pinned(home, &directory)
                .await
                .map_err(|_| "Managed Claude profile unavailable.")?;
            if check != target {
                return Err("Managed Claude profile changed.");
            }
            found = Some(Chat {
                binary: binary.into(),
                target,
                cwd,
                policy,
                previous: rows.into_iter().filter_map(|row| row.session_id).collect(),
            });
        }
    }
    if unavailable {
        return Err("Managed Claude inventory unavailable.");
    }
    found.ok_or("Managed Claude parent binding or session unavailable.")
}

fn handle(output: &[u8]) -> Option<&str> {
    let first = std::str::from_utf8(output).ok()?.lines().next()?;
    let handle = first.strip_prefix("backgrounded · ")?;
    (handle.len() == 8
        && handle
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some(handle)
}

impl Chat {
    pub(in crate::integration) async fn launch(self, prompt: &str) -> Result<Launch> {
        let mut command = automatic_command(&self.binary, &self.target)?;
        command.current_dir(&self.cwd).arg("--bg");
        self.policy.apply(&mut command);
        command.args(["--", prompt]);
        let output = process::output(command, Duration::from_secs(30), OUTPUT_LIMIT).await?;
        if !output.status.success()
            && output.stdout.is_empty()
            && output.stderr.starts_with(b"Workspace not trusted.")
        {
            return Ok(Launch::Failed("Claude declined the untrusted workspace."));
        }
        ensure!(output.status.success(), "Claude launch unconfirmed");
        let handle = handle(&output.stdout).context("Claude launch receipt unavailable")?;
        // A short handle by itself is neither unique across profiles nor a full
        // child identity. Retry only the inventory read, never the launch.
        for _ in 0..3 {
            let mut candidate = None;
            for row in inventory(&self.binary, &self.target).await? {
                if row.native_kind == "background"
                    && row.native_id.as_deref() == Some(handle)
                    && row.cwd == self.cwd
                    && let Some(id) = row.session_id
                    && id.starts_with(handle)
                    && !self.previous.contains(&id)
                {
                    ensure!(
                        candidate.replace(id).is_none(),
                        "ambiguous Claude child identity"
                    );
                }
            }
            if let Some(id) = candidate {
                receipt::confirm(&self.target.directory, &id, &self.cwd, prompt).await?;
                return Ok(Launch::Started(id));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        anyhow::bail!("Claude child identity unconfirmed")
    }
}
