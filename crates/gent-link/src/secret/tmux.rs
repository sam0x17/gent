//! Never fall back to tmux's most recent client. A shared Codex app-server
//! can retain the launching terminal's environment for unrelated threads.
use super::PromptFallback as Fallback;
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
        concat!(
            "#{{C/r:(^|[ ])Calling gent[.]gent_secret_request([(]|[ ]*$)}} #{{C:{}}} ",
            "#{{C/r:^[ ]*[•◦] Calling[ ]*$}} #{{C/r:^[ ]*└ gent[.]gent_secret_request[(]}}"
        ),
        &id[24..]
    )
}

#[derive(PartialEq, Eq)]
struct Target {
    tty: String,
    pane: String,
    pid: String,
}

fn select(lines: &str, host: Host, parent: Option<&str>) -> Result<Target, Fallback> {
    let mut found = None;
    let mut reason = Fallback::NoMatchingTerminal;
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
            header,
            branch,
        ] = fields.as_slice()
        else {
            continue;
        };
        let number = |s: &str| s.parse::<u32>().map_err(|_| Fallback::NoMatchingTerminal);
        match host {
            Host::Codex if cmd.starts_with("codex") => {
                // A long Codex call wraps after “Calling”. Both rows must
                // be adjacent in this client. tmux reports zero for a miss.
                let header = number(header)?;
                let branch = number(branch)?;
                let split = header > 0 && header.checked_add(1) == Some(branch);
                if number(tool)? == 0 && !split {
                    if number(reference)? > 0 && reason == Fallback::NoMatchingTerminal {
                        reason = Fallback::ActiveCallNotVisible;
                    }
                    continue;
                }
                if number(reference)? == 0 {
                    reason = Fallback::RequestReferenceNotVisible;
                    continue;
                }
            }
            Host::ClaudeCode if parent == Some(*pp) && cmd.starts_with("claude") => {}
            _ => continue,
        }
        if found.is_some() {
            return Err(Fallback::AmbiguousTerminal);
        }
        if *control != "0"
            || *ro != "0"
            || *mode != "0"
            || !tty.starts_with("/dev/")
            || !pane.starts_with('%')
        {
            return Err(Fallback::NoMatchingTerminal);
        }
        if number(width)? < 72 || number(height)? < 15 {
            return Err(Fallback::TerminalTooSmall);
        }
        found = Some(Target {
            tty: tty.to_string(),
            pane: pane.to_string(),
            pid: pid.to_string(),
        });
    }
    found.ok_or(reason)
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

async fn target(host: Host, id: &str, parent: Option<&str>) -> Result<Target, Fallback> {
    let fmt = format!(
        "#{{client_tty}} #{{pane_id}} #{{pane_tty}} #{{pane_current_command}} #{{client_pid}} #{{client_control_mode}} #{{client_readonly}} #{{pane_in_mode}} #{{client_width}} #{{client_height}} {}",
        if host == Host::Codex {
            filter(id)
        } else {
            "0 0 0 0".into()
        }
    );
    let result = tmux()
        .args(["list-clients", "-F", &fmt])
        .stdout(Stdio::piped())
        .output()
        .await
        .map_err(|_| Fallback::NoMatchingTerminal)?;
    if !result.status.success() {
        return Err(Fallback::NoMatchingTerminal);
    }
    select(
        std::str::from_utf8(&result.stdout).map_err(|_| Fallback::NoMatchingTerminal)?,
        host,
        parent,
    )
}

async fn start(home: &Path, host: Host, id: &str) -> Result<(), Fallback> {
    let exe = std::env::current_exe().map_err(|_| Fallback::LaunchFailed)?;
    if !exe.is_absolute()
        || !home.is_absolute()
        || [home, &exe].iter().any(|p| {
            p.to_str()
                .is_none_or(|s| s.contains('#') || s.chars().any(char::is_control))
        })
    {
        return Err(Fallback::LaunchFailed);
    }
    let parent = match host {
        Host::Codex => None,
        Host::ClaudeCode => Some(parent_tty().await.ok_or(Fallback::NoMatchingTerminal)?),
        Host::Quip => return Err(Fallback::NoMatchingTerminal),
    };
    let mut reason = Fallback::NoMatchingTerminal;
    for _ in 0..8 {
        let t = match target(host, id, parent.as_deref()).await {
            Ok(t) => t,
            Err(e @ (Fallback::AmbiguousTerminal | Fallback::TerminalTooSmall)) => return Err(e),
            Err(e) => {
                reason = e;
                tokio::time::sleep(Duration::from_millis(125)).await;
                continue;
            }
        };
        if target(host, id, parent.as_deref()).await.as_ref() != Ok(&t) {
            return Err(Fallback::TerminalChanged);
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
            .map_err(|_| Fallback::LaunchFailed)?;
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        return Ok(());
    }
    Err(reason)
}

pub(super) async fn launch(home: &Path, host: Host, id: &str) -> Result<(), Fallback> {
    tokio::time::timeout(Duration::from_secs(3), start(home, host, id))
        .await
        .unwrap_or(Err(Fallback::LookupTimedOut))
}

#[cfg(test)]
mod tests {
    use super::*;
    const CLIENT: &str = "/dev/pts/2 %0 /dev/pts/7 codex 234 0 0 0 120 40";
    #[test]
    fn require_single_foreground_or_visible_call() {
        let line = format!("{CLIENT} 0 0 0 0");
        assert!(select(&line, Host::Codex, None).is_err());
        assert!(select(&line, Host::Codex, Some("/dev/pts/7")).is_err());
        assert!(
            select(
                &line.replace("codex", "claude"),
                Host::ClaudeCode,
                Some("/dev/pts/7")
            )
            .is_ok()
        );
        let active = format!("{CLIENT} 8 5 0 0");
        assert!(select(&active, Host::Codex, None).is_ok());
        assert_eq!(
            select(&format!("{active}\n{active}"), Host::Codex, None).err(),
            Some(Fallback::AmbiguousTerminal)
        );
        assert!(select(&active.replace("codex", "bash"), Host::Codex, None).is_err());
        assert!(select(&active, Host::ClaudeCode, None).is_err());
        assert_eq!(
            select(&active.replace("120", "45"), Host::Codex, None).err(),
            Some(Fallback::TerminalTooSmall)
        );
        assert!(select(&active.replace("0 0 0 120", "0 1 0 120"), Host::Codex, None).is_err());
    }

    #[test]
    fn split_call_needs_adjacent_rows_and_a_reference_on_the_same_client() {
        let check = |rows| select(&format!("{CLIENT} {rows}"), Host::Codex, None).err();
        assert_eq!(check("0 5 8 9"), None);
        for rows in ["0 5 8 10", "0 5 0 1", "0 5 9 8", "0 5 8 0"] {
            assert_eq!(check(rows), Some(Fallback::ActiveCallNotVisible));
        }
        assert_eq!(check("0 0 8 9"), Some(Fallback::RequestReferenceNotVisible));
        assert_eq!(
            check(&format!("0 0 8 9\n{CLIENT} 0 5 0 0")),
            Some(Fallback::RequestReferenceNotVisible)
        );
    }
}
