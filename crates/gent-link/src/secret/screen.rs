//! GNU Screen has no popup. Open an ephemeral window in the uniquely
//! identified foreground session. A shared Codex server's STY and WINDOW
//! can belong to a different client and are never used to choose a target.
use super::PromptFallback as Fallback;
use crate::integration::Host;
use rustix::{
    fs::{MemfdFlags, Mode, OFlags, memfd_create, open},
    process, termios,
};
use std::{
    fs::{self, File},
    io::Read,
    os::{
        fd::AsRawFd,
        unix::fs::{PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;
use zeroize::Zeroizing;

fn screen() -> Command {
    let mut cmd = Command::new("screen");
    cmd.kill_on_drop(true)
        .env_remove("STY")
        .env_remove("WINDOW")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

async fn query(cmd: &mut Command) -> Option<String> {
    let result = cmd.stdout(Stdio::piped()).output().await.ok()?;
    result.status.success().then_some(())?;
    String::from_utf8(result.stdout).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    session: String,
    client: u32,
    window: String,
    host_pid: u32,
    tty: String,
}

// Only single-user, attached sessions. Screen's "(Attached)" includes
// sessions with several displays attached by the same user.
fn single_display(server: u32) -> Option<PathBuf> {
    let mut display = None;
    for entry in fs::read_dir(format!("/proc/{server}/fd")).ok()? {
        let path = fs::read_link(entry.ok()?.path()).ok()?;
        if path.as_os_str().as_encoded_bytes().starts_with(b"/dev/tty") {
            // A second attachment can also be on a physical console.
            return None;
        }
        if path.starts_with("/dev/pts") && !path.ends_with("ptmx") {
            if display.is_some() {
                return None;
            }
            display = Some(path);
        }
    }
    display
}

// Screen 4 lacks %T. Its direct child starts with exactly these four
// Screen-created fields before the inherited environment. Stop at WINDOW.
// Refuse renumbered windows, replaced shells and unfamiliar layouts.
fn legacy_window(mut input: impl Read, session: &str, window: &str) -> Option<()> {
    for (key, expected) in [
        ("STY=", Some(session)),
        ("TERM=", None),
        ("TERMCAP=", None),
        ("WINDOW=", Some(window)),
    ] {
        let mut field = Zeroizing::new(Vec::new());
        loop {
            let mut byte = [0];
            input.read_exact(&mut byte).ok()?;
            if byte[0] == 0 {
                break;
            }
            field.push(byte[0]);
            if field.len() > 8192
                || (field.len() <= key.len() && !key.as_bytes().starts_with(&field))
            {
                return None;
            }
        }
        let value = field.strip_prefix(key.as_bytes())?;
        if expected.is_some_and(|want| value != want.as_bytes()) {
            return None;
        }
    }
    Some(())
}

struct Process<'a> {
    pid: u32,
    parent: u32,
    leader: u32,
    foreground: bool,
    tty: &'a str,
    command: &'a str,
}

fn process_row(line: &str) -> Option<Process<'_>> {
    let mut fields = line.split_whitespace();
    let pid = fields.next()?.parse().ok()?;
    let parent = fields.next()?.parse().ok()?;
    let leader = fields.next()?.parse().ok()?;
    let group = fields.next()?;
    let foreground = group == fields.next()?;
    let tty = fields.next()?;
    let command = fields.next()?;
    Some(Process {
        pid,
        parent,
        leader,
        foreground,
        tty,
        command,
    })
}

fn usable_tty(tty: &str) -> Option<bool> {
    tty.strip_prefix("pts/")?.parse::<u32>().ok()?;
    let fd = open(
        format!("/dev/{tty}"),
        OFlags::RDONLY | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let size = termios::tcgetwinsize(fd).ok()?;
    Some(size.ws_col >= 72 && size.ws_row >= 15)
}

async fn focused(
    session: &str,
    server: u32,
    processes: &[Process<'_>],
    host: Host,
) -> Option<Target> {
    let display = single_display(server)?;
    // @echo is quiet. Never ask for titles, command arguments or scrollback.
    let reply = query(screen().args([
        "-S",
        session,
        "-Q",
        "@echo",
        "-p",
        "%p %+p %n %?%Ffocused%:away%? %T %f",
    ]))
    .await?;
    let mut fields = reply.split_whitespace();
    let pid = fields.next()?.parse::<u32>().ok()?;
    let client = fields.next()?.parse::<u32>().ok()?;
    let window = fields.next()?;
    let focus = fields.next()?;
    let tty = fields.next()?;
    if pid != server || client == server || focus != "focused" || fields.any(|f| f.contains('&')) {
        return None;
    }
    window.parse::<u32>().ok()?;
    processes
        .iter()
        .find(|p| p.pid == client && p.foreground && display == Path::new("/dev").join(p.tty))?;
    let mut target = None;
    for p in processes.iter().filter(|p| p.foreground) {
        match host {
            Host::Codex if p.command.starts_with("codex") => {}
            Host::ClaudeCode
                if p.command.starts_with("claude")
                    && process::getppid()?.as_raw_pid() as u32 == p.pid => {}
            _ => continue,
        }
        if !processes
            .iter()
            .any(|s| s.pid == p.leader && s.parent == server && s.tty == p.tty)
        {
            continue;
        }
        if tty == "0T" {
            let header = File::open(format!("/proc/{}/environ", p.leader)).ok()?;
            if legacy_window(header, session, window).is_none() {
                continue;
            }
        } else if tty.strip_prefix("/dev/") != Some(p.tty) {
            continue;
        }
        if target.is_some() {
            return None;
        }
        target = Some(Target {
            session: session.into(),
            client,
            window: window.into(),
            host_pid: p.pid,
            tty: p.tty.into(),
        });
    }
    target
}

// A Screen PTY survives detach. Check the original display again in the
// fresh helper and throughout input, including just before submission.
pub(super) fn attached(client: u32) -> bool {
    let Some(server) = process::getppid() else {
        return false;
    };
    let Ok(tty) = fs::read_link(format!("/proc/{client}/fd/0")) else {
        return false;
    };
    single_display(server.as_raw_pid() as u32).as_ref() == Some(&tty)
}

fn safe_path(path: &Path) -> bool {
    // Screen reparses even separate -X arguments (variables and control keys).
    path.is_absolute()
        && path.to_str().is_some_and(|s| {
            s.len() < 320 && !s.chars().any(|c| c.is_control() || "$^\\\"'".contains(c))
        })
}

fn matches_call(bytes: &[u8], reference: &[u8]) -> Result<(), Fallback> {
    fn tool(line: &[u8]) -> bool {
        line.strip_prefix(b"gent.gent_secret_request")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"("))
    }

    // Codex moves long invocations onto the next line. GNU Screen 4
    // hardcopy can emit just the low byte of the alternating •/◦ indicator
    // and the └ branch. Compact mode has a ▸ or tool count prefix.
    // Require adjacent rows. A completed call or a different tool with
    // the same arguments is not an active request.
    let mut calling = false;
    let active = bytes.split(|&b| b == b'\n').any(|row| {
        let line = row.trim_ascii();
        let header = line
            .strip_prefix("• ".as_bytes())
            .or_else(|| line.strip_prefix("◦ ".as_bytes()))
            .or_else(|| line.strip_prefix(b"\" "))
            .or_else(|| line.strip_prefix(b"\xe6 "))
            .unwrap_or(line);
        let branch = line
            .strip_prefix("└ ".as_bytes())
            .or_else(|| line.strip_prefix(b"\x14 "));
        // Keep the existing inline match independent of the indicator.
        let inline = line
            .windows(b"Calling ".len())
            .enumerate()
            .any(|(i, word)| {
                word == b"Calling "
                    && (i == 0 || line[i - 1] == b' ')
                    && tool(&line[i + word.len()..])
            });
        let matched = inline || (calling && branch.is_some_and(tool));
        calling = header == b"Calling";
        matched
    });
    let referenced = bytes.windows(reference.len()).any(|w| w == reference);
    match (active, referenced) {
        (true, true) => Ok(()),
        (true, false) => Err(Fallback::RequestReferenceNotVisible),
        (false, true) => Err(Fallback::ActiveCallNotVisible),
        (false, false) => Err(Fallback::NoMatchingTerminal),
    }
}

async fn visible(target: &Target, id: &str) -> Option<Result<(), Fallback>> {
    // Screen has no equivalent to tmux's match-only #{C:}. Check only
    // the visible foreground Codex page in anonymous memory, before entry.
    // The private alias disappears before the fd can be reused, even when
    // a delayed -X command arrives after cancellation. No text on disk.
    let file = File::from(memfd_create("gent-screen", MemfdFlags::CLOEXEC).ok()?);
    let alias = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .ok()?;
    let dir = alias.path().join("fds");
    symlink(format!("/proc/{}/fd", std::process::id()), &dir).ok()?;
    let path = dir.join(file.as_raw_fd().to_string());
    if !safe_path(&path) {
        return None;
    }
    if !screen()
        .args([
            "-S",
            &target.session,
            "-p",
            &target.window,
            "-X",
            "hardcopy",
        ])
        .arg(path)
        .status()
        .await
        .ok()?
        .success()
    {
        return None;
    }
    // A query on the same socket fences the asynchronous hardcopy.
    query(screen().args(["-S", &target.session, "-Q", "@echo", "ok"])).await?;
    drop(alias);
    let size = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if size == 0 || size > 1024 * 1024 {
        return None;
    }
    let mut bytes = Zeroizing::new(vec![0; size]);
    (&file).read_exact(&mut bytes).ok()?;
    Some(matches_call(&bytes, &id.as_bytes()[24..]))
}

async fn target(host: Host, id: &str) -> Result<Target, Fallback> {
    let sessions = query(screen().arg("-ls"))
        .await
        .ok_or(Fallback::NoMatchingTerminal)?;
    let attached: Vec<_> = sessions
        .lines()
        .filter(|line| line.ends_with("(Attached)"))
        .collect();
    if attached.is_empty() {
        return Err(Fallback::NoMatchingTerminal);
    }
    if attached.len() > 32 {
        return Err(Fallback::AmbiguousTerminal);
    }
    let rows = query(
        Command::new("/bin/ps")
            .args([
                "-u",
                &process::getuid().as_raw().to_string(),
                "-o",
                "pid=,ppid=,sid=,pgid=,tpgid=,tty=,comm=",
            ])
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stderr(Stdio::null()),
    )
    .await
    .ok_or(Fallback::ScreenWindowUnverified)?;
    let processes: Vec<_> = rows.lines().filter_map(process_row).collect();
    let mut found = None;
    let mut reason = Fallback::ScreenWindowUnverified;
    for line in attached {
        let session = line
            .split_whitespace()
            .next()
            .ok_or(Fallback::ScreenWindowUnverified)?;
        let server = session
            .split_once('.')
            .and_then(|(pid, _)| pid.parse().ok())
            .ok_or(Fallback::ScreenWindowUnverified)?;
        let Some(candidate) = focused(session, server, &processes, host).await else {
            continue;
        };
        match usable_tty(&candidate.tty) {
            Some(true) => {}
            Some(false) => {
                reason = Fallback::TerminalTooSmall;
                continue;
            }
            None => continue,
        }
        if host == Host::Codex
            && let Err(missing) = visible(&candidate, id)
                .await
                .ok_or(Fallback::ScreenPageUnavailable)?
        {
            // An idle client must not mask a failure on the requesting client.
            if missing != Fallback::NoMatchingTerminal
                && reason != Fallback::RequestReferenceNotVisible
            {
                reason = missing;
            }
            continue;
        }
        if found.is_some() {
            return Err(Fallback::AmbiguousTerminal);
        }
        found = Some(candidate);
    }
    found.ok_or(reason)
}

async fn start(home: &Path, host: Host, id: &str) -> Result<(), Fallback> {
    let exe = std::env::current_exe().map_err(|_| Fallback::LaunchFailed)?;
    if !safe_path(home) || !safe_path(&exe) {
        return Err(Fallback::LaunchFailed);
    }
    let t = target(host, id).await?;
    if target(host, id).await? != t {
        return Err(Fallback::TerminalChanged);
    }
    // Direct execution in a new PTY. The requester controls no command,
    // window title, session selector or path. Never inject terminal input.
    screen()
        .args([
            "-S",
            &t.session,
            "-p",
            &t.window,
            "-X",
            "screen",
            "-t",
            "Gent Secrets",
        ])
        .arg(exe)
        .arg("--home")
        .arg(home)
        .args([
            "secret",
            "enter",
            id,
            "--screen-client",
            &t.client.to_string(),
        ])
        .status()
        .await
        .is_ok_and(|status| status.success())
        .then_some(())
        .ok_or(Fallback::LaunchFailed)
}

pub(super) async fn launch(home: &Path, host: Host, id: &str) -> Result<(), Fallback> {
    tokio::time::timeout(Duration::from_secs(3), start(home, host, id))
        .await
        .unwrap_or(Err(Fallback::LookupTimedOut))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_screen_checks_only_the_fixed_window_header() {
        let header = b"STY=1.test\0TERM=screen\0TERMCAP=term\0WINDOW=2\0extra";
        let mut input = header.as_slice();
        legacy_window(&mut input, "1.test", "2").unwrap();
        assert_eq!(input, b"extra");
        assert!(legacy_window(header.as_slice(), "1.other", "2").is_none());
        assert!(legacy_window(header.as_slice(), "1.test", "1").is_none());
        assert!(legacy_window(&header[11..], "1.test", "2").is_none());
    }

    #[test]
    fn active_call_and_request_must_both_be_visible() {
        let reference = b"123456abcdef";
        assert_eq!(
            matches_call(b"Idle", reference),
            Err(Fallback::NoMatchingTerminal)
        );
        for page in [
            "◦ Calling gent.gent_secret_request({})\n123456abcdef",
            "◦ Calling\n  └ gent.gent_secret_request({})\n123456abcdef",
            "Gent Secrets 123456abcdef\nCalling gent.gent_secret_request",
            "Gent Secrets 123456abcdef\n    ▸ Calling gent.gent_secret_request",
            "Gent Secrets 123456abcdef\n  2 tool calls · Calling gent.gent_secret_request",
            "• Calling gent.gent_secret_request({})\n123456abcdef",
            "Opening Gent Secrets 123456abcdef\r\n• Calling\r\n  └ gent.gent_secret_request({",
            "Opening Gent Secrets 123456abcdef\n\" Calling\n  \x14 gent.gent_secret_request({",
        ] {
            assert_eq!(matches_call(page.as_bytes(), reference), Ok(()));
            assert_eq!(
                matches_call(page.as_bytes(), b"987654abcdef"),
                Err(Fallback::RequestReferenceNotVisible)
            );
        }
        assert_eq!(
            matches_call(
                b"123456abcdef\n\xe6 Calling\n  \x14 gent.gent_secret_request({",
                reference
            ),
            Ok(())
        );
        for page in [
            "Called gent.gent_secret_request",
            "• Called\n  └ gent.gent_secret_request({})",
            "• Calling\n  └ gent.gent_secret_request_status({})",
            "• Calling\n  └ gent.gent_identity({})\n  └ gent.gent_secret_request({})",
            "• Calling\n\n  └ gent.gent_secret_request({})",
            "• Calling\n  └ another.gent_secret_request({})",
            "• Calling\n  gent.gent_secret_request({})",
        ] {
            assert_eq!(
                matches_call(format!("123456abcdef\n{page}").as_bytes(), reference),
                Err(Fallback::ActiveCallNotVisible)
            );
        }
    }

    #[test]
    fn reject_screen_expansions() {
        assert!(safe_path(Path::new("/home/test user/.gent")));
        for path in [
            "relative",
            "/data/$HOME",
            "/data/\\x1b",
            "/data/^C",
            "/data/\n",
        ] {
            assert!(!safe_path(Path::new(path)));
        }
    }
}
