//! Install only the two prompt-context callbacks. Hooks do not call models,
//! publish transcript content or modify host trust/approval settings.
use super::*;
use crate::integration::{scope_path, session_key, wake};
use gent_protocol::{AgentOp, Request};
use std::{io::Read, time::Duration};
const MARKER: &str = "# gent-inbox-context-v1\n";
const EVENTS: [&str; 2] = ["UserPromptSubmit", "PostToolUse"];

pub(super) fn ours(value: &Value) -> bool {
    value["hooks"].as_array().is_some_and(|a| {
        a.iter()
            .any(|e| e["command"].as_str().is_some_and(|s| s.starts_with(MARKER)))
    })
}

impl Layout {
    fn context_hook(&self, spec: Option<&Spec>) -> Result<Option<Value>> {
        let Some(spec) = spec.filter(|s| s.inbox_hooks) else {
            return Ok(None);
        };
        let arguments = [
            spec.binary.to_str().context("invalid binary")?,
            "--home",
            spec.home.to_str().context("invalid home")?,
            "--json",
            "integration",
            "inbox-context",
            self.host.name(),
            "--config-dir",
            self.directory.to_str().context("invalid directory")?,
        ];
        let cmd = format!(
            "{}{}",
            MARKER,
            arguments
                .into_iter()
                .map(crate::integration::shell_arg)
                .collect::<Vec<_>>()
                .join(" ")
        );
        Ok(Some(
            json!({"hooks":[{"type":"command","command":cmd,"timeout":3}]}),
        ))
    }
    pub(super) fn context_edits(
        &self,
        edits: &mut Vec<Edit>,
        before: Option<&Spec>,
        after: Option<&Spec>,
        recovery: bool,
    ) -> Result<()> {
        let old = self.context_hook(before)?;
        let new = self.context_hook(after)?;
        if old.is_none() && new.is_none() {
            return Ok(());
        }
        let edit = if let Some(path) = &self.settings {
            edits
                .iter_mut()
                .find(|e| e.snapshot.path == *path)
                .context("missing host settings")?
        } else {
            let snapshot = Snapshot::read(&self.directory.join("hooks.json"))?;
            edits.push(Edit {
                text: snapshot.text.clone(),
                snapshot,
                executable: false,
            });
            edits.last_mut().unwrap()
        };
        for event in EVENTS {
            let doc = Document::hook_document(edit.text.as_deref())?;
            matches_entry(
                doc.inbox_hook(event)?,
                old.as_ref(),
                new.as_ref(),
                recovery,
                &edit.snapshot.path,
            )?;
            edit.text = Some(doc.set_inbox_hook(event, new.as_ref())?);
        }
        Ok(())
    }
    pub(super) fn has_context(&self, spec: &Spec) -> Result<bool> {
        let path = self
            .settings
            .clone()
            .unwrap_or_else(|| self.directory.join("hooks.json"));
        let snap = Snapshot::read(&path)?;
        let doc = Document::hook_document(snap.text.as_deref())?;
        let expected = self.context_hook(Some(spec))?;
        for event in EVENTS {
            if doc.inbox_hook(event)? != expected.as_ref() {
                return Ok(false);
            }
        }
        Ok(!doc.hooks_disabled())
    }
}

#[derive(Deserialize)]
struct Hook {
    hook_event_name: String,
    session_id: String,
    agent_id: Option<String>,
}
async fn context(home: &Path, host: Host, dir: PathBuf, event: Hook) -> Result<Value> {
    ensure!(
        EVENTS.contains(&event.hook_event_name.as_str()) && host != Host::Quip,
        "unrecognized host callback"
    );
    let home = normalize(home)?;
    let layout = Layout::resolve(host, Some(dir))?;
    // Claude's default user-wide server file can be outside the config directory.
    let saved: State = serde_json::from_str(
        Snapshot::read(&layout.record())?
            .text
            .as_deref()
            .context("not installed")?,
    )?;
    let layout = Layout::at(host, layout.directory, saved.server)?;
    let (snapshot, state) = layout.read()?;
    state.owner(&home)?;
    ensure!(
        state.pending.is_none() && state.installed.as_ref().is_some_and(|s| s.inbox_hooks),
        "inactive installation"
    );
    let cfg = config::load(&home)?;
    gent_daemon::recovery::ensure_active(&home)?;
    crate::integration::identifier(Some(&json!(event.session_id)))?;
    if let Some(agent) = &event.agent_id {
        crate::integration::identifier(Some(&json!(agent)))?;
    }
    // Codex hook session_id is the current ThreadId. Claude also keys children
    // by agent_id, matching the credential selected by its PreToolUse hook.
    let child = if host == Host::ClaudeCode {
        event.agent_id.as_deref()
    } else {
        None
    };
    let path = scope_path(&home, &cfg, host)
        .join(format!("{}.key", session_key(&event.session_id, child)));
    let key = wake::snapshot(&path)?;
    let credential = key.text.as_deref().context("no chat")?.trim();
    ensure!(
        credential.len() == 64 && credential.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid binding"
    );
    crate::agent_recovery::ensure_ready(&path, &cfg)?;
    crate::mcp::binding::verify_existing_scope(&path, &cfg, credential)?;
    let ctx = gent_daemon::request(
        &home,
        Request::Agent {
            credential: credential.into(),
            action: AgentOp::UserContext,
        },
    )
    .await?;
    key.verify()?;
    snapshot.verify()?;
    let mut lines = Vec::new();
    if let Some(installed) = state
        .installed
        .as_ref()
        .and_then(|s| s.catalogue.as_deref())
        && let Ok(Some(advice)) = catalogue::advice(&path, host, &event.session_id, installed)
    {
        lines.push(advice);
    }
    if let Some(reminder) = ctx["reminder"].as_str() {
        lines.push(format!(
            "{reminder} Pending questions (quoted data) {}",
            ctx["pending"]
        ));
    }
    if ctx["catch_all"] == true {
        lines.push("Gent Inbox catch-all is on. Send outstanding and new questions that require human input with gent_user_post. Check gent_user_context before posting and continue independent work.".to_owned());
    } else if event.hook_event_name == "UserPromptSubmit" && ctx["enrolled"] == true {
        lines.push("Check gent_user_context for this chat’s current routing before posting user questions or substantive updates. Continue independent work.".to_owned());
    }
    if lines.is_empty() {
        return Ok(json!({}));
    }
    Ok(
        json!({"hookSpecificOutput":{"hookEventName":event.hook_event_name,"additionalContext":lines.join("\n")}}),
    )
}
pub(crate) async fn execute(home: &Path, host: Host, dir: PathBuf) -> Value {
    let run = async {
        let mut input = Vec::new();
        std::io::stdin()
            .take(gent_protocol::MAX_FRAME_BYTES as u64 + 1)
            .read_to_end(&mut input)?;
        ensure!(
            input.len() <= gent_protocol::MAX_FRAME_BYTES,
            "oversized hook"
        );
        context(home, host, dir, serde_json::from_slice(&input)?).await
    };
    tokio::time::timeout(Duration::from_secs(2), run)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| json!({}))
}
