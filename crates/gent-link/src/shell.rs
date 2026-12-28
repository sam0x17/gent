//! Owner-facing terminal and destination permissions.
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand, ValueEnum};
use gent_daemon::{
    config,
    tunnel::{self, Action, Output, Request, Scope},
};
use gent_protocol::OwnerOp;
use rustix::termios::{self, OptionalActions, Termios};
use serde_json::Value;
use std::{
    io::{self, IsTerminal},
    path::Path,
};
use tokio::{
    io::AsyncWriteExt,
    signal::unix::{SignalKind, signal},
};
use uuid::Uuid;

#[derive(Args)]
pub(crate) struct Permissions {
    /// Review pending requests on a destination that trusts this admin.
    #[arg(long, global = true)]
    node: Option<String>,
    #[command(subcommand)]
    command: Option<Edit>,
}

#[derive(Subcommand)]
enum Edit {
    /// Allow human or chat-node from a node name/ID or '*', chat by ID, or reviewer by admin node.
    Allow { scope: Kind, subject: String },
    /// Remove a grant and disconnect sessions that lose access. '*' clears the entire audience.
    Revoke { scope: Kind, subject: String },
    /// Remember this exact requesting chat until revoked.
    Approve { request: Uuid },
    /// Reject a pending request.
    Deny { request: Uuid },
    /// Stop a live terminal without changing permissions.
    Disconnect { session: Uuid },
    /// Revoke all inbound grants and reviewers, dismiss requests and disconnect all terminals.
    Off,
}
#[derive(ValueEnum, Clone, Copy)]
enum Kind {
    Human,
    ChatNode,
    Chat,
    Reviewer,
}

pub(crate) async fn manage(home: &Path, node: Option<String>, action: Action) -> Result<Value> {
    ensure!(
        matches!(
            action,
            Action::Inspect {}
                | Action::Set { .. }
                | Action::Decide { .. }
                | Action::Disable {}
                | Action::Disconnect { .. }
        ),
        "invalid shell permission action"
    );
    let req = Request {
        credential: config::read_private(&home.join("owner.key"))?,
        chat: false,
        node,
        action,
    };
    Ok(tunnel::connect(home, req).await?.0)
}

pub(crate) async fn permissions(home: &Path, args: Permissions) -> Result<Value> {
    let action = match args.command {
        None => Action::Inspect {},
        Some(Edit::Off) => Action::Disable {},
        Some(Edit::Disconnect { session }) => Action::Disconnect { session },
        Some(Edit::Approve { request }) => Action::Decide {
            request,
            approve: true,
        },
        Some(Edit::Deny { request }) => Action::Decide {
            request,
            approve: false,
        },
        Some(edit) => {
            let allow = matches!(edit, Edit::Allow { .. });
            let (scope, subject) = match edit {
                Edit::Allow { scope, subject } | Edit::Revoke { scope, subject } => {
                    (scope, subject)
                }
                _ => unreachable!(),
            };
            let scope = match scope {
                Kind::Human => Scope::Human,
                Kind::ChatNode => Scope::ChatNode,
                Kind::Chat => Scope::Chat,
                Kind::Reviewer => Scope::Reviewer,
            };
            let subject =
                if subject == "*" || scope == Scope::Chat || Uuid::parse_str(&subject).is_ok() {
                    subject
                } else {
                    crate::node::resolve_id(&crate::owner(home, OwnerOp::Nodes).await?, &subject)?
                        .to_owned()
                };
            Action::Set {
                scope,
                subject,
                allow,
            }
        }
    };
    manage(home, args.node, action).await
}

struct Restore(Termios);
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(io::stdin(), OptionalActions::Flush, &self.0);
    }
}

fn size() -> Result<(u16, u16)> {
    let s = termios::tcgetwinsize(io::stdin())?;
    Ok((s.ws_row.max(1), s.ws_col.max(1)))
}

fn terminal_input() -> Result<async_io::Async<std::fs::File>> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "gent shell requires a foreground terminal"
    );
    let name = termios::ttyname(io::stdin(), Vec::new())?;
    ensure!(
        name == termios::ttyname(io::stdout(), Vec::new())?
            && termios::tcgetpgrp(io::stdin())? == rustix::process::getpgrp(),
        "gent shell requires a foreground terminal"
    );
    // Use a fresh open file description: setting nonblocking on a dup of
    // stdin would change the caller's shell too. macOS kqueue rejects read
    // interest on the /dev/tty alias with EINVAL, but accepts the actual PTY.
    #[cfg(target_os = "macos")]
    let file = {
        use rustix::fs::{Mode, OFlags, fstat, open};
        let fd = open(
            name.as_c_str(),
            OFlags::RDONLY | OFlags::NOCTTY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?;
        let input = fstat(io::stdin())?;
        let opened = fstat(&fd)?;
        ensure!(
            (input.st_dev, input.st_ino, input.st_rdev)
                == (opened.st_dev, opened.st_ino, opened.st_rdev),
            "terminal changed while opening Gent Shell"
        );
        std::fs::File::from(fd)
    };
    #[cfg(not(target_os = "macos"))]
    let file = std::fs::File::open("/dev/tty")?;
    Ok(async_io::Async::new(file)?)
}

pub(crate) async fn run(home: &Path, node: String, forward: bool) -> Result<()> {
    let tty = terminal_input().context("could not open local Gent Shell input")?;
    let (rows, cols) = size()?;
    let (info, stream, _agent) = tunnel::connect_terminal(
        home,
        Request {
            credential: config::read_private(&home.join("owner.key"))?,
            node: Some(node),
            chat: false,
            action: Action::Open { rows, cols },
        },
        forward,
    )
    .await?;
    let mut change = signal(SignalKind::window_change())?;
    let mut hup = signal(SignalKind::hangup())?;
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let (mut read, mut write) = stream.into_split();
    eprintln!(
        "Gent Shell · {} · {:.1} ms · SSH agent {} · exit the shell or press Enter then ~. to disconnect",
        info["route"]["path"].as_str().unwrap_or("connected"),
        info["route"]["rtt_ms"].as_f64().unwrap_or_default(),
        if info["ssh_agent_forwarded"] == true {
            "forwarded"
        } else {
            "off"
        }
    );
    let restore = Restore(termios::tcgetattr(io::stdin())?);
    let mut raw = restore.0.clone();
    raw.make_raw();
    termios::tcsetattr(io::stdin(), OptionalActions::Flush, &raw)?;
    let send = async {
        let mut buf = [0; 8192];
        let mut escape = Escape {
            newline: true,
            pending: false,
        };
        loop {
            tokio::select! {
                n=tty.read_with(|f|Ok(rustix::io::read(f,&mut buf[..])?))=>{
                    let n=n.context("could not read local Gent Shell input")?;
                    if n==0{return Ok::<_,anyhow::Error>(0)}
                    let Some(data)=escape.filter(&buf[..n]) else{return Ok(0)};
                    if !data.is_empty(){tunnel::input(&mut write,&data).await?}
                }
                _=change.recv()=>{
                    let (rows,cols)=size()?;
                    tunnel::resize(&mut write,rows,cols).await?;
                }
            }
        }
    };
    let receive = async {
        let mut out = tokio::io::stdout();
        loop {
            match tunnel::output(&mut read).await? {
                Output::Bytes(bytes) => {
                    out.write_all(&bytes).await?;
                    out.flush().await?;
                }
                Output::Exit(code) => return Ok::<_, anyhow::Error>(code),
            }
        }
    };
    let code = tokio::select! {
        r=send=>r?,
        r=receive=>r?,
        _=hup.recv()=>0,
        _=term.recv()=>0,
        _=interrupt.recv()=>0,
    };
    drop(restore);
    ensure!(code == 0, "remote shell exited with status {code}");
    Ok(())
}

struct Escape {
    newline: bool,
    pending: bool,
}
impl Escape {
    fn filter(&mut self, data: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(data.len() + 1);
        for &b in data {
            if self.pending {
                self.pending = false;
                if b == b'.' {
                    return None;
                }
                if b != b'~' {
                    out.push(b'~')
                }
            } else if self.newline && b == b'~' {
                self.pending = true;
                continue;
            }
            out.push(b);
            self.newline = matches!(b, b'\n' | b'\r');
        }
        Some(out)
    }
}

#[test]
fn shell_escape_only_at_line_start_and_across_reads() {
    let mut esc = Escape {
        newline: true,
        pending: false,
    };
    assert_eq!(esc.filter(b"a~.\r~~.\r~").unwrap(), b"a~.\r~.\r");
    assert!(esc.filter(b".").is_none());
}
