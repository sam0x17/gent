//! A first-login TUI can own a thread in-process for its entire lifetime.
//! Its authenticated MCP child can enqueue on that thread through Codex's
//! shared queue. Never infer a live terminal from a persisted registration.
use super::{Bindings, Registry, Runner, agent, dispatch_standalone};
use anyhow::{Context, Result};
use gent_protocol::{AgentOp, wake::WakeTarget};
use rustix::process::{Pid, getppid};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

struct Terminal {
    pid: Pid,
    executable: PathBuf,
}

impl Terminal {
    fn connected() -> Option<&'static Self> {
        static PARENT: OnceLock<Option<Terminal>> = OnceLock::new();
        PARENT
            .get_or_init(Self::current)
            .as_ref()
            .filter(|parent| getppid() == Some(parent.pid))
    }

    fn current() -> Option<Self> {
        let pid = getppid()?;
        let executable = interactive_parent(pid)?;
        let name = executable.file_name()?.to_str()?;
        if !matches!(
            name,
            "codex"
                | "codex-x86_64-unknown-linux-musl"
                | "codex-aarch64-unknown-linux-musl"
                | "codex-x86_64-apple-darwin"
                | "codex-aarch64-apple-darwin"
        ) || getppid() != Some(pid)
        {
            return None;
        }
        Some(Self { pid, executable })
    }
}

pub(crate) fn managed_terminal(home: &Path, socket: &Path) -> bool {
    Terminal::connected().is_some()
        && crate::integration::runtime::terminal_profile(home, socket).is_ok()
}

fn local_launch<'a>(args: impl Iterator<Item = &'a [u8]>) -> bool {
    // Honor native opt-outs and remote targets. Only inspect the direct
    // parent's launch arguments. Never record them or use them in a command.
    !args.skip(1).any(|arg| {
        matches!(
            arg,
            b"--no-daemon"
                | b"--remote"
                | b"--cloud"
                | b"app-server"
                | b"exec"
                | b"e"
                | b"review"
                | b"mcp-server"
        ) || arg.starts_with(b"--remote=")
    })
}

#[cfg(target_os = "linux")]
fn interactive_parent(pid: Pid) -> Option<PathBuf> {
    let parent = PathBuf::from(format!("/proc/{}", pid.as_raw_pid()));
    let input = std::fs::read_link(parent.join("fd/0")).ok()?;
    if !input.starts_with("/dev/pts")
        && !input
            .as_os_str()
            .as_encoded_bytes()
            .starts_with(b"/dev/tty")
    {
        return None;
    }
    let args = std::fs::read(parent.join("cmdline")).ok()?;
    if !local_launch(args.split(|b| *b == 0)) {
        return None;
    }
    std::fs::canonicalize(parent.join("exe")).ok()
}

#[cfg(target_os = "macos")]
fn interactive_parent(pid: Pid) -> Option<PathBuf> {
    use std::{os::unix::ffi::OsStrExt, process::Command};
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let tty = Command::new("/bin/ps")
        .args(["-p", &pid.as_raw_pid().to_string(), "-o", "tty="])
        .output()
        .ok()?;
    if !tty.status.success() || matches!(tty.stdout.trim_ascii(), b"" | b"?" | b"??") {
        return None;
    }

    // macOS ps can report just argv[0] for comm and flattens argument boundaries.
    let pid = sysinfo::Pid::from_u32(pid.as_raw_pid().try_into().ok()?);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        false,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    let process = system.process(pid)?;
    let executable = process.exe()?;
    if !executable.is_absolute()
        || process.cmd().is_empty()
        || !local_launch(process.cmd().iter().map(|arg| arg.as_bytes()))
    {
        return None;
    }
    std::fs::canonicalize(executable).ok()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn interactive_parent(_: Pid) -> Option<PathBuf> {
    None
}

pub(crate) fn watch(home: PathBuf, socket: PathBuf, bindings: Arc<Mutex<Bindings>>) -> Runner {
    Runner(tokio::spawn(async move {
        let Ok(Some(terminal)) = tokio::task::spawn_blocking(Terminal::connected).await else {
            return;
        };
        if !socket.ends_with("app-server-control/app-server-control.sock") {
            return;
        }
        let Ok(registry) = Registry::codex(&home, &socket) else {
            return;
        };
        let interval = Duration::from_secs(5);
        let mut delay = interval;
        while getppid() == Some(terminal.pid) {
            let threads = bindings
                .lock()
                .expect("host bindings lock poisoned")
                .terminal_threads();
            let result = tick(&home, &registry, terminal, threads).await;
            delay = match result {
                Ok(()) => interval,
                Err(error) => {
                    if delay == interval {
                        eprintln!("Gent: standalone Codex delivery is pending: {error}");
                    }
                    (delay * 2).min(Duration::from_secs(60))
                }
            };
            tokio::time::sleep(delay).await;
        }
    }))
}

async fn tick(
    home: &Path,
    registry: &Registry,
    terminal: &Terminal,
    threads: Vec<(String, Arc<crate::mcp::binding::Opened>)>,
) -> Result<()> {
    let mut connected = false;
    let mut last_error = None;
    for (thread, _binding) in threads {
        let credential = match pending_credential(home, registry, &thread).await {
            Ok(Some(credential)) => credential,
            Ok(None) => continue,
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };
        if !connected {
            crate::integration::runtime::ensure_terminal_endpoint(
                home,
                &registry.endpoint,
                &terminal.executable,
            )
            .await?;
            connected = true;
        }
        if getppid() != Some(terminal.pid) {
            break;
        }
        if let Err(error) = dispatch_standalone(home, registry, &thread, &credential).await {
            last_error = Some(error);
        }
    }
    last_error.map_or(Ok(()), Err)
}

async fn pending_credential(
    home: &Path,
    registry: &Registry,
    thread: &str,
) -> Result<Option<String>> {
    let Some(credential) = registry.credential(thread)? else {
        return Ok(None);
    };
    for op in [
        AgentOp::WakePending,
        AgentOp::WakeDirectPending {
            target: WakeTarget::Codex {
                thread_id: thread.to_owned(),
            },
        },
    ] {
        let demand = agent(home, &credential, op).await?;
        if !demand["pending"]
            .as_array()
            .context("invalid wake pending result")?
            .is_empty()
        {
            return Ok(Some(credential));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_repair_respects_explicit_host_selection() {
        assert!(local_launch(
            [b"codex".as_slice(), b"resume", b"--last"].into_iter()
        ));
        for argument in [
            "--no-daemon",
            "--remote",
            "--remote=unix://",
            "--cloud",
            "app-server",
            "exec",
        ] {
            assert!(!local_launch(
                [b"codex".as_slice(), argument.as_bytes()].into_iter()
            ));
        }
    }
}
