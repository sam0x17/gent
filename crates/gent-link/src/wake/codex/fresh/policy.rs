//! Narrow a fresh host configuration using the bound parent's last native turn context.
use super::*;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read};

#[derive(Deserialize)]
struct Row<T> {
    r#type: String,
    payload: T,
}

#[derive(Deserialize)]
struct Identity {
    id: String,
}

#[derive(Deserialize, Default)]
struct Fields {
    cwd: Option<PathBuf>,
    approval_policy: Option<Value>,
    active_permission_profile: Option<Value>,
    sandbox_policy: Option<Value>,
    permission_profile: Option<Value>,
    #[serde(default)]
    disabled_plugin_ids: Vec<String>,
    approvals_reviewer: Option<String>,
}

#[derive(Default)]
pub(super) struct Caps(Option<Fields>);

impl Caps {
    pub(super) fn read(thread: &Value, parent: &str, cwd: &Path) -> Result<Self> {
        let Some(path) = thread["path"].as_str().map(Path::new) else {
            return Ok(Self(None));
        };
        ensure!(
            path.is_absolute()
                && path.file_name().and_then(|f| f.to_str()).is_some_and(|s| s
                    .starts_with("rollout-")
                    && s.ends_with(&format!("-{parent}.jsonl"))),
            "native parent rollout identity changed"
        );
        let mut f = crate::integration::naming::open_metadata(path)?;
        let mut header = Vec::new();
        BufReader::new((&mut f).take(512 * 1024)).read_until(b'\n', &mut header)?;
        ensure!(
            header.ends_with(b"\n"),
            "incomplete native session metadata"
        );
        let first: Row<Identity> = serde_json::from_slice(&header)?;
        ensure!(
            first.r#type == "session_meta" && first.payload.id == parent,
            "native parent rollout identity changed"
        );
        let fields = crate::integration::scheduled_spawn::policy::latest(
            &mut f,
            &["turn_context"],
            |row: Row<Fields>| {
                let payload = row.payload;
                ensure!(
                    payload.cwd.as_deref() == Some(cwd),
                    "native permission context changed workspace"
                );
                Ok(Some(payload))
            },
        )?;
        Ok(Self(fields))
    }

    pub(super) fn turn(&self, started: &Value) -> Result<Value> {
        let mut turn = json!({});
        let Some(parent) = &self.0 else {
            return Ok(turn);
        };
        if let Some(policy) = &parent.approval_policy {
            let child = &started["approvalPolicy"];
            ensure!(!child.is_null(), "missing native approval policy");
            if child != policy && child != "never" {
                match policy.as_str() {
                    Some("never") => turn["approvalPolicy"] = json!("never"),
                    Some("untrusted") if child == "on-request" => {
                        turn["approvalPolicy"] = json!("untrusted")
                    }
                    Some("on-request") => (),
                    _ => turn["approvalPolicy"] = json!("never"),
                }
            }
        }
        if parent.approvals_reviewer.as_deref() == Some("user")
            && started["approvalsReviewer"] == "auto_review"
        {
            turn["approvalsReviewer"] = json!("user");
        }
        if !parent.disabled_plugin_ids.is_empty() {
            let mut ids: BTreeSet<String> =
                serde_json::from_value(started["disabledPluginIds"].clone())?;
            ids.extend(parent.disabled_plugin_ids.iter().cloned());
            turn["disabledPluginIds"] = json!(ids);
        }
        if let Some(sandbox) = &parent.sandbox_policy {
            let kind = sandbox["type"].as_str();
            if kind == Some("danger-full-access") {
                return Ok(turn);
            }
            ensure!(
                matches!(kind, Some("workspace-write" | "read-only")),
                "unsupported external native sandbox"
            );
            let child = &started["sandbox"];
            let mut narrower = child.clone();
            let net = sandbox["network_access"] == true;
            // Only the native resolver knows which path rules belong to a
            // named profile. Never derive protected exceptions from filenames.
            let same_profile = parent.active_permission_profile.as_ref().is_some_and(|p| {
                p["id"].as_str().is_some_and(|id| !id.is_empty())
                    && p["id"] == started["activePermissionProfile"]["id"]
                    && p["extends"] == started["activePermissionProfile"]["extends"]
            });
            let fs = parent
                .permission_profile
                .as_ref()
                .and_then(|p| p.get("file_system"));
            let entries = fs.and_then(|fs| fs["entries"].as_array());
            let unrestricted_reads = entries.is_none_or(|rules| {
                rules.iter().any(|r| {
                    r["path"] == json!({"type":"special","value":{"kind":"root"}})
                        && r["access"] == "read"
                }) && rules
                    .iter()
                    .all(|r| matches!(r["access"].as_str(), Some("read" | "write")))
            });
            ensure!(
                same_profile || unrestricted_reads,
                "parent has a distinct restricted read scope"
            );
            // The legacy start receipt cannot enumerate effective file rules.
            // Keep detailed write scopes only when the native profile matches.
            let detailed_write_scope = entries.is_some();
            match child["type"].as_str() {
                Some("readOnly") => (),
                Some("workspaceWrite")
                    if kind == Some("workspace-write")
                        && (same_profile || !detailed_write_scope) =>
                {
                    let roots = sandbox["writable_roots"].as_array();
                    let child_roots = narrower["writableRoots"]
                        .as_array_mut()
                        .context("missing child writable roots")?;
                    child_roots.retain(|r| roots.is_some_and(|allowed| allowed.contains(r)));
                    for (key, field) in [
                        ("excludeTmpdirEnvVar", "exclude_tmpdir_env_var"),
                        ("excludeSlashTmp", "exclude_slash_tmp"),
                    ] {
                        if sandbox[field] == true {
                            narrower[key] = json!(true);
                        }
                    }
                }
                Some("workspaceWrite" | "dangerFullAccess") => {
                    narrower = json!({"type":"readOnly","networkAccess":false})
                }
                _ => anyhow::bail!("unsupported native child sandbox"),
            }
            if !net && narrower["networkAccess"] == true {
                narrower["networkAccess"] = json!(false);
            }
            if narrower != *child {
                // Replacing a custom child profile with its legacy sandbox
                // projection could lose a native path-specific read restriction.
                ensure!(
                    started["activePermissionProfile"].is_null()
                        || matches!(
                            started["activePermissionProfile"]["id"].as_str(),
                            Some(":workspace" | ":read-only")
                        ),
                    "custom workspace permissions cannot safely be intersected"
                );
                turn["sandboxPolicy"] = narrower;
            }
        }
        Ok(turn)
    }
}
