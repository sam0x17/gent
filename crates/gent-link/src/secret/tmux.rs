//! Never fall back to tmux's most recent client. A shared Codex app-server
//! can retain the launching terminal's environment for unrelated threads.
use crate::integration::Host;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::Command;

fn tmux() -> Command {
    let mut cmd = Command::new("tmux");
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .arg("-N");
    cmd
}

// A shared app-server has no controlling TTY and can inherit another
// client's tmux socket. Require both the active operation and the public
// reference in the same pane. tmux returns only match line numbers.
// This routes a prompt, never authenticates the request or approves it.
fn filter(id: &str) -> String {
    format!(
        "#{{C:Calling gent.gent_secret_request}} #{{C:{}}}",
        &id[24..]
    )
}

#[derive(PartialEq, Eq)]
struct Target {
    tty: String,
    pane: String,
    pid: String,
}

fn select(lines: &str, host: Host, parent: Option<&str>) -> Option<Target> {
    let mut found = None;
    for line in lines.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let [
            tty,
            pane,
            pp,
            cmd,
            pid,
            control,
            ro,
            mode,
            width,
            height,
            tool,
            reference,
        ] = fields.as_slice()
        else {
            continue;
        };
        let visible = tool.parse::<usize>().ok()? > 0 && reference.parse::<usize>().ok()? > 0;
        let foreground = parent == Some(*pp);
        let matches = match host {
            Host::Codex => cmd.starts_with("codex") && visible,
            Host::ClaudeCode => foreground && cmd.starts_with("claude"),
            Host::Quip => false,
        };
        if !matches {
            continue;
        }
        if found.is_some()
            || *control != "0"
            || *ro != "0"
            || *mode != "0"
            || width.parse::<usize>().ok()? < 72
            || height.parse::<usize>().ok()? < 15
            || !tty.starts_with("/dev/")
            || !pane.starts_with('%')
        {
            return None;
        }
        found = Some(Target {
            tty: tty.to_string(),
            pane: pane.to_string(),
            pid: pid.to_string(),
        });
    }
    found
}

async fn parent_tty() -> Option<String> {
    let parent = rustix::process::getppid()?;
    let result = Command::new("/bin/ps")
        .args([
            "-p",
            &parent.as_raw_pid().to_string(),
            "-o",
            "tty=,pgid=,tpgid=",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    let text = std::str::from_utf8(&result.stdout).ok()?;
    let fields: Vec<_> = text.split_whitespace().collect();
    let [path, group, foreground] = fields.as_slice() else {
        return None;
    };
    if !result.status.success()
        || path.starts_with('?')
        || group != foreground
        || rustix::process::getppid() != Some(parent)
    {
        return None;
    }
    #[cfg(target_os = "macos")]
    if path.starts_with('s') {
        return Some(format!("/dev/tty{path}"));
    }
    Some(format!("/dev/{path}"))
}

async fn target(host: Host, id: &str, parent: Option<&str>) -> Option<Target> {
    let fmt = format!(
        "#{{client_tty}} #{{pane_id}} #{{pane_tty}} #{{pane_current_command}} #{{client_pid}} #{{client_control_mode}} #{{client_readonly}} #{{pane_in_mode}} #{{client_width}} #{{client_height}} {}",
        if host == Host::Codex {
            filter(id)
        } else {
            "0 0".into()
        }
    );
    let result = tmux()
        .args(["list-clients", "-F", &fmt])
        .stdout(Stdio::piped())
        .output()
        .await
        .ok()?;
    if !result.status.success() {
        return None;
    }
    select(std::str::from_utf8(&result.stdout).ok()?, host, parent)
}

async fn start(home: &Path, host: Host, id: &str) -> Option<()> {
    let exe = std::env::current_exe().ok()?;
    if !exe.is_absolute()
        || !home.is_absolute()
        || [home, &exe].iter().any(|p| {
            p.to_str()
                .is_none_or(|s| s.contains('#') || s.chars().any(char::is_control))
        })
    {
        return None;
    }
    let parent = match host {
        Host::Codex => None,
        Host::ClaudeCode => Some(parent_tty().await?),
        Host::Quip => return None,
    };
    for _ in 0..8 {
        if let Some(t) = target(host, id, parent.as_deref()).await {
            if target(host, id, parent.as_deref()).await.as_ref() != Some(&t) {
                return None;
            }
            // Multiple arguments use exec, never a shell. No model-provided
            // labels, keys, paths or shell fragments appear in this command.
            let mut child = tmux()
                .kill_on_drop(false)
                .args([
                    "display-popup",
                    "-E",
                    "-w",
                    "72",
                    "-h",
                    "15",
                    "-c",
                    &t.tty,
                    "-t",
                    &t.pane,
                ])
                .arg(&exe)
                .arg("--home")
                .arg(home)
                .args(["secret", "enter", id])
                .spawn()
                .ok()?;
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            return Some(());
        }
        tokio::time::sleep(Duration::from_millis(125)).await;
    }
    None
}

pub(super) async fn launch(home: &Path, host: Host, id: &str) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(3), start(home, host, id)).await,
        Ok(Some(()))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_single_foreground_or_visible_call() {
        let line = "/dev/pts/2 %0 /dev/pts/7 codex 234 0 0 0 120 40 0 0";
        assert!(select(line, Host::Codex, None).is_none());
        assert!(select(line, Host::Codex, Some("/dev/pts/7")).is_none());
        assert!(
            select(
                &line.replace("codex", "claude"),
                Host::ClaudeCode,
                Some("/dev/pts/7")
            )
            .is_some()
        );
        let active = line.replace("40 0 0", "40 8 5");
        assert!(select(&active, Host::Codex, None).is_some());
        assert!(select(&format!("{active}\n{active}"), Host::Codex, None).is_none());
        assert!(select(&active.replace("codex", "bash"), Host::Codex, None).is_none());
        assert!(select(&active, Host::ClaudeCode, None).is_none());
        assert!(select(&active.replace("120", "45"), Host::Codex, None).is_none());
    }
}
