//! Use Quip's supported all-branch interchange. Never copy its database,
//! environment, daemon socket or Gent credentials into the destination.
use super::{
    Host, config, executable, install,
    quip::{self, Profile},
    runtime, scope, scope_path, wake,
};
use crate::mcp::binding;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Association {
    pub sessions: Vec<Uuid>,
    selected: Option<Uuid>,
    native_key: Option<(Host, String)>,
}

pub(crate) struct Project {
    pub root: PathBuf,
    pub private: Vec<PathBuf>,
    pub association: Association,
    profile: Option<Profile>,
    versions: Vec<Value>,
}

async fn configured(home: &Path) -> Result<Option<Profile>> {
    let status = install::status(home, Some(Host::Quip), None)?;
    if status["state"] != "configured" || status["current_home"] != true {
        return Ok(None);
    }
    let config = Path::new(
        status["server_config"]
            .as_str()
            .context("missing Quip profile")?,
    )
    .parent()
    .context("invalid Quip profile")?;
    let profile = runtime::quip_profile(&executable::resolve(Host::Quip)?, config).await?;
    ensure!(
        quip::enabled(home, &profile)?,
        "Quip integration is disabled"
    );
    Ok(Some(profile))
}

async fn command(
    profile: &Profile,
    args: &[&str],
    path: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<Value> {
    let mut cmd = tokio::process::Command::new(executable::resolve(Host::Quip)?);
    cmd.current_dir("/")
        .env_clear()
        .arg("--state-dir")
        .arg(&profile.state)
        .arg("--config-dir")
        .arg(&profile.config)
        .arg("session")
        .args(args);
    if let Some(path) = path {
        cmd.arg(path);
    }
    if let Some(cwd) = cwd {
        cmd.arg("--cwd").arg(cwd);
    }
    let out = runtime::process::output(cmd, Duration::from_secs(120), 8 * 1024 * 1024).await?;
    ensure!(
        out.status.success(),
        "Quip session {} failed; check that the selected Quip daemon is running",
        args[0]
    );
    serde_json::from_slice(&out.stdout).context("invalid Quip session response")
}

fn cwd(row: &Value) -> Result<PathBuf> {
    let path = row["binding"]["cwd_override"]
        .as_str()
        .or_else(|| row["cwd"].as_str())
        .context("Quip did not report the working directory")?;
    ensure!(
        Path::new(path).is_absolute(),
        "invalid Quip working directory"
    );
    Ok(PathBuf::from(path))
}

async fn sessions(profile: &Profile) -> Result<Vec<Value>> {
    super::discovery::quip::sessions(&executable::resolve(Host::Quip)?, profile).await
}

fn matching(rows: &[Value], root: &Path) -> Result<Vec<Value>> {
    let mut selected = vec![];
    for row in rows {
        if row["archived"] == false && cwd(row)?.canonicalize().is_ok_and(|path| path == root) {
            selected.push(row.clone());
        }
    }
    selected.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(selected)
}

fn native(
    home: &Path,
    cfg: &config::Config,
    provider: &str,
    tag: &str,
) -> Result<Option<(Host, String)>> {
    let host = match provider {
        "codex" => Host::Codex,
        "claude-code" => Host::ClaudeCode,
        _ => return Ok(None),
    };
    let folder = scope_path(home, cfg, host);
    if !folder.try_exists()? {
        return Ok(None);
    }
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "key") {
            continue;
        }
        let key = wake::snapshot(&path)?;
        let Some(secret) = key.text.as_deref().map(str::trim) else {
            continue;
        };
        if quip::tag(secret) == tag {
            binding::verify_existing_scope(&path, cfg, secret)?;
            key.verify()?;
            return Ok(Some((
                host,
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .context("invalid native key name")?
                    .to_owned(),
            )));
        }
    }
    Ok(None)
}

impl Project {
    pub async fn discover(
        home: &Path,
        provider: &str,
        tag: &str,
        source: Option<PathBuf>,
    ) -> Result<Self> {
        let cfg = config::load(home)?;
        let selected =
            quip::Destination::load(&quip::folder(home, &cfg), tag, &cfg)?.map(|d| d.chat);
        let profile = if let Some(chat) = &selected {
            ensure!(
                quip::enabled(home, &chat.profile)?,
                "enable the source Quip integration before moving this chat"
            );
            Some(chat.profile.clone())
        } else {
            ensure!(
                provider != "quip",
                "cannot verify this Quip chat's session binding"
            );
            configured(home).await?
        };
        let mut private = vec![home.to_path_buf()];
        let mut rows = vec![];
        if let Some(profile) = &profile {
            private.extend([profile.state.clone(), profile.config.clone()]);
            rows = sessions(profile).await?;
        }
        let root = if let Some(chat) = &selected {
            let row = rows
                .iter()
                .find(|s| s["id"] == chat.session)
                .context("the bound Quip chat is unavailable or archived")?;
            let root = cwd(row)?
                .canonicalize()
                .context("Quip working directory is missing")?;
            if let Some(path) = source {
                ensure!(
                    path.canonicalize()? == root,
                    "the source directory differs from this Quip chat"
                );
            }
            root
        } else {
            source
                .context("this host does not record a project path; supply --source-dir")?
                .canonicalize()?
        };
        let versions = matching(&rows, &root)?;
        let association = Association {
            sessions: versions
                .iter()
                .map(|s| serde_json::from_value(s["id"].clone()))
                .collect::<Result<_, _>>()?,
            selected: selected.map(|c| Uuid::parse_str(&c.session)).transpose()?,
            native_key: native(home, &cfg, provider, tag)?,
        };
        Ok(Self {
            root,
            private,
            association,
            profile,
            versions,
        })
    }
    pub async fn export(&self, folder: &Path, mut progress: impl FnMut(usize)) -> Result<()> {
        if let Some(profile) = &self.profile {
            for (i, id) in self.association.sessions.iter().enumerate() {
                progress(i + 1);
                let path = folder.join(format!("{id}.jsonl"));
                let reply =
                    command(profile, &["export", &id.to_string()], Some(&path), None).await?;
                ensure!(
                    reply["session_id"] == id.to_string() && path.symlink_metadata()?.is_file(),
                    "Quip export could not be verified"
                );
            }
        }
        Ok(())
    }
    pub async fn verify(&self) -> Result<()> {
        if let Some(profile) = &self.profile {
            ensure!(
                matching(&sessions(profile).await?, &self.root)? == self.versions,
                "Quip conversations changed; pause activity and retry the move"
            );
        }
        Ok(())
    }
}

pub(crate) struct Target {
    profile: Option<Profile>,
    folder: PathBuf,
    key: Option<String>,
}

impl Target {
    pub async fn check(
        home: &Path,
        plan: &Association,
        dest: &Path,
        transfer: Uuid,
    ) -> Result<Self> {
        let cfg = config::load(home)?;
        let profile = if plan.sessions.is_empty() {
            None
        } else {
            let profile = configured(home)
                .await?
                .context("enable Gent in Quip on the destination before moving")?;
            for row in sessions(&profile).await? {
                ensure!(
                    cwd(&row)? != dest,
                    "destination already has a Quip conversation in that directory"
                );
            }
            Some(profile)
        };
        let (folder, key) = if let Some(session) = plan.selected {
            ensure!(
                plan.sessions.contains(&session),
                "missing selected Quip session"
            );
            (scope_path(home, &cfg, Host::Quip), None)
        } else if let Some((host, ref name)) = plan.native_key {
            ensure!(
                host != Host::Quip
                    && name.len() == 64
                    && name.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid native binding"
            );
            (scope_path(home, &cfg, host), Some(name.clone()))
        } else {
            (home.join("migrated-bindings"), Some(transfer.to_string()))
        };
        if let Some(key) = &key {
            ensure!(
                wake::snapshot(&folder.join(format!("{key}.key")))?
                    .text
                    .is_none(),
                "destination already has a binding for this conversation"
            );
        }
        Ok(Self {
            profile,
            folder,
            key,
        })
    }

    pub async fn import(
        self,
        home: &Path,
        plan: &Association,
        folder: &Path,
        dest: &Path,
        mut progress: impl FnMut(usize) -> Result<()>,
    ) -> Result<(binding::Opened, PathBuf)> {
        let mut selected = None;
        if let Some(profile) = &self.profile {
            for (i, id) in plan.sessions.iter().enumerate() {
                progress(i + 1)?;
                let path = folder.join(format!("{id}.jsonl"));
                ensure!(path.symlink_metadata()?.is_file(), "missing Quip export");
                let result = command(profile, &["import"], Some(&path), Some(dest)).await?;
                ensure!(
                    result["applied"] == true && cwd(&result["session"])? == dest,
                    "Quip did not create a fresh conversation in the destination directory"
                );
                if Some(*id) == plan.selected {
                    let session: Uuid = serde_json::from_value(result["session"]["id"].clone())?;
                    selected = Some(quip::Chat {
                        profile: profile.clone(),
                        session: session.to_string(),
                    });
                }
            }
        }
        let key = match &selected {
            Some(chat) => chat.key()?,
            None => self.key.context("missing target binding")?,
        };
        let cfg = config::load(home)?;
        if let Some((host, _)) = plan.native_key {
            scope(home, host)?;
        } else if selected.is_some() {
            scope(home, Host::Quip)?;
        } else {
            config::private_dir(&self.folder)?;
        }
        let path = self.folder.join(format!("{key}.key"));
        ensure!(
            wake::snapshot(&path)?.text.is_none(),
            "destination chat already has a binding"
        );
        let opened = binding::create_new(&path, &cfg)?;
        if let Some(chat) = selected {
            quip::remember(
                &self.folder,
                &chat.profile,
                &chat.session,
                &opened.credential,
            )?;
        }
        Ok((opened, path))
    }
}
