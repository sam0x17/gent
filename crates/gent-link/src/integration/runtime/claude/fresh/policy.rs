//! Inspect native permission metadata only. No parent arguments or transcript
//! text are transferred to the new process.
use super::*;
use crate::managed_file::{Snapshot, normalize};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    session_id: String,
    cwd: PathBuf,
    link_scan_path: Option<PathBuf>,
    respawn_flags: Vec<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    session_id: Option<String>,
    permission_mode: Option<String>,
    is_sidechain: Option<bool>,
}
#[derive(Default)]
pub(super) struct Policy {
    restricted_mode: bool,
    limited_tools: bool,
    strict_mcp: bool,
    no_slash_commands: bool,
}

pub(super) fn history(projects: &Path, filename: &str) -> Result<Option<PathBuf>> {
    let mut path = None;
    if projects.is_dir() {
        for (i, entry) in std::fs::read_dir(projects)?.enumerate() {
            ensure!(i < 4096, "native project inventory too large");
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let p = entry.path().join(filename);
                if p.try_exists()? {
                    ensure!(
                        path.replace(p).is_none(),
                        "ambiguous Claude session history"
                    );
                }
            }
        }
    }
    Ok(path)
}

impl Policy {
    fn mode(&mut self, mode: &str) -> Result<()> {
        match mode {
            "plan" | "dontAsk" => self.restricted_mode = true,
            "default" | "manual" | "auto" | "acceptEdits" | "bypassPermissions" => (),
            _ => anyhow::bail!("unsupported native permission mode"),
        }
        Ok(())
    }

    pub(super) fn read(profile: &Path, session: &str, cwd: &Path) -> Result<Self> {
        let mut policy = Self::default();
        let projects = normalize(&profile.join("projects"))?;
        let filename = format!("{session}.jsonl");
        let file = Snapshot::read(&profile.join("jobs").join(&session[..8]).join("state.json"))?;
        let mut transcript = None;
        if let Some(text) = file.text.as_deref() {
            file.private()?;
            ensure!(text.len() <= 128 * 1024, "oversize native job metadata");
            let job: Job = serde_json::from_str(text)?;
            ensure!(
                job.session_id == session && job.cwd == cwd,
                "native job identity changed"
            );
            let mut flags = job.respawn_flags.iter().peekable();
            while let Some(flag) = flags.next() {
                let (key, val) = flag
                    .split_once('=')
                    .map_or((flag.as_str(), None), |(k, v)| (k, Some(v)));
                match key {
                    "--permission-mode" | "--inherit-permission-mode" => {
                        policy.mode(
                            val.or_else(|| flags.next().map(String::as_str))
                                .context("missing permission mode")?,
                        )?;
                    }
                    "--tools" => {
                        let selection = val.or_else(|| flags.next().map(String::as_str));
                        if selection != Some("default") {
                            policy.limited_tools = true;
                        }
                    }
                    "--disallowed-tools" | "--disallowedTools" => {
                        if val
                            .or_else(|| flags.peek().map(|s| s.as_str()))
                            .is_some_and(|s| !s.is_empty() && !s.starts_with("--"))
                        {
                            policy.limited_tools = true;
                        }
                    }
                    "--disable-slash-commands" => policy.no_slash_commands = true,
                    "--strict-mcp-config" => policy.strict_mcp = true,
                    // Arbitrary invocation-local settings and agents can carry
                    // narrower deny rules. Do not import or execute them.
                    "--settings" | "--setting-sources" | "--restricted" | "--safe-mode"
                    | "--bare" | "--agent" | "--agents" => {
                        anyhow::bail!("custom native restriction")
                    }
                    _ => (),
                }
            }
            transcript = job.link_scan_path;
        }
        if transcript.is_none() {
            transcript = history(&projects, &filename)?;
        }
        if let Some(path) = transcript {
            let path = normalize(&path)?;
            ensure!(
                path.parent().and_then(Path::parent) == Some(projects.as_path())
                    && path.file_name() == Some(filename.as_ref()),
                "native history outside managed profile"
            );
            if path.try_exists()?
                && let Some(mode) = crate::integration::scheduled_spawn::policy::latest(
                    &mut crate::integration::naming::open_metadata(&path)?,
                    &["permission-mode", "user"],
                    |row: Row| {
                        Ok((row.session_id.as_deref() == Some(session)
                            && row.is_sidechain != Some(true))
                        .then_some(row.permission_mode)
                        .flatten())
                    },
                )?
            {
                policy.mode(&mode)?;
            }
        }
        Ok(policy)
    }

    pub(super) fn apply(&self, command: &mut Command) {
        if self.limited_tools || self.restricted_mode {
            // plan and dontAsk can be combined with tighter site settings.
            // Fixed read tools plus denial of prompts preserves both limits.
            let tools = if self.limited_tools {
                ""
            } else {
                "Read,Glob,Grep"
            };
            command.args([
                "--permission-mode",
                "dontAsk",
                "--tools",
                tools,
                "--strict-mcp-config",
                "--disable-slash-commands",
            ]);
        } else {
            // This native fallback leaves workspace permission settings in
            // force, while avoiding --bg's unattended automatic-mode fallback.
            command.args(["--inherit-permission-mode", "default"]);
            if self.strict_mcp {
                command.arg("--strict-mcp-config");
            }
            if self.no_slash_commands {
                command.arg("--disable-slash-commands");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_policy_uses_only_native_limits_in_this_profile() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path();
        let session = uuid::Uuid::new_v4().to_string();
        let dir = profile.join("jobs").join(&session[..8]);
        config::private_dir(&dir)?;
        let project = profile.join("projects/fixture");
        config::private_dir(&project)?;
        let history = project.join(format!("{session}.jsonl"));
        let args = |flags: Value, mode: &str| -> Result<Vec<String>> {
            config::write_private(
                &dir.join("state.json"),
                &serde_json::to_vec(
                    &json!({"sessionId":session,"cwd":profile,"linkScanPath":history,"respawnFlags":flags}),
                )?,
            )?;
            let row = json!({"type":"permission-mode","permissionMode":mode,"sessionId":session});
            config::write_private(&history, format!("{row}\n").as_bytes())?;
            let p = Policy::read(profile, &session, profile)?;
            let mut command = Command::new("claude");
            p.apply(&mut command);
            Ok(command
                .as_std()
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect())
        };
        let standard = ["--inherit-permission-mode", "default"];
        assert_eq!(
            args(
                json!([
                    "--tools",
                    "default",
                    "--allowedTools",
                    "Bash",
                    "--dangerously-skip-permissions"
                ]),
                "bypassPermissions"
            )?,
            standard
        );
        let narrowed = [
            "--permission-mode",
            "dontAsk",
            "--tools",
            "Read,Glob,Grep",
            "--strict-mcp-config",
            "--disable-slash-commands",
        ];
        assert_eq!(args(json!([]), "plan")?, narrowed);
        assert_eq!(
            args(json!(["--permission-mode", "dontAsk"]), "default")?,
            narrowed
        );
        let restricted = args(json!(["--disallowed-tools", "Read"]), "default")?;
        assert_eq!(&restricted[2..4], &["--tools", ""]);
        assert!(args(json!(["--settings", "/some/parent/settings"]), "default").is_err());
        Ok(())
    }
}
