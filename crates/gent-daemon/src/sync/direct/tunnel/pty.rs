//! A real controlling terminal for the daemon's OS account. The peer can
//! supply terminal dimensions and keystrokes, never argv, an account or env.
use super::*;
use crate::tunnel::MAX_DATA;
use async_io::Async;
use filedescriptor::FileDescriptor;
use portable_pty::{CommandBuilder, MasterPty, PtySize};
use std::os::fd::{AsRawFd, RawFd};

fn size(rows: u16, cols: u16) -> Result<PtySize> {
    ensure!(
        (1..=4096).contains(&rows) && (1..=4096).contains(&cols),
        "invalid terminal dimensions"
    );
    Ok(PtySize {
        rows,
        cols,
        ..Default::default()
    })
}

#[cfg(not(test))]
fn login() -> Result<CommandBuilder> {
    use nix::unistd::{User, geteuid};
    let account = User::from_uid(geteuid())?.context("no local login account")?;
    login_command(account)
}

fn login_command(account: nix::unistd::User) -> Result<CommandBuilder> {
    ensure!(
        account.shell.is_absolute() && account.dir.is_dir(),
        "no local login shell or home"
    );
    let mut cmd = CommandBuilder::new_default_prog();
    cmd.env_clear();
    cmd.env("SHELL", &account.shell);
    cmd.env("HOME", &account.dir);
    cmd.env("USER", &account.name);
    cmd.env("LOGNAME", &account.name);
    cmd.env("PATH", "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin");
    cmd.env("TERM", "xterm-256color");
    cmd.env(
        "LANG",
        if cfg!(target_os = "macos") {
            "en_US.UTF-8"
        } else {
            "C.UTF-8"
        },
    );
    cmd.cwd(account.dir);
    ensure!(
        cmd.get_shell() == account.shell.to_str().context("invalid login shell")?,
        "unavailable login shell"
    );
    Ok(cmd)
}

// Unit and paired transport tests never source the developer's startup files.
#[cfg(test)]
fn login() -> Result<CommandBuilder> {
    let mut cmd = CommandBuilder::new("/bin/sh");
    cmd.env_clear();
    cmd.env("HOME", "/");
    cmd.env("PATH", "/usr/bin:/bin");
    cmd.env("PS1", "fixture$ ");
    cmd.cwd("/");
    cmd.arg("-i");
    Ok(cmd)
}

struct Master(Box<dyn MasterPty + Send>);
impl AsRawFd for Master {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd().expect("Unix PTY")
    }
}

struct Child(Option<Box<dyn portable_pty::Child + Send + Sync>>);
impl Drop for Child {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            // portable-pty allows a grace interval after HUP. Keep that wait
            // off both the async reactor and the store lock.
            tokio::task::spawn_blocking(move || {
                if !matches!(child.try_wait(), Ok(Some(_))) {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            });
        }
    }
}

pub(super) struct Terminal {
    master: Master,
    fd: Async<FileDescriptor>,
    child: Child,
}

impl Terminal {
    pub(super) async fn start(
        rows: u16,
        cols: u16,
        agent: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        let (master, fd, child) = tokio::task::spawn_blocking(move || -> Result<_> {
            let pair = portable_pty::native_pty_system().openpty(size(rows, cols)?)?;
            let master = Master(pair.master);
            let fd = FileDescriptor::dup(&master)?;
            let mut command = login()?;
            if let Some(path) = agent {
                command.env("SSH_AUTH_SOCK", path);
            }
            let child = Child(Some(pair.slave.spawn_command(command)?));
            Ok((master, fd, child))
        })
        .await??;
        Ok(Self {
            master,
            fd: Async::new(fd)?,
            child,
        })
    }

    pub(super) async fn run(
        mut self,
        mut send: impl tokio::io::AsyncWrite + Unpin,
        mut recv: impl tokio::io::AsyncRead + Unpin,
    ) -> Result<()> {
        let fd = &self.fd;
        let incoming = async move {
            loop {
                let len = recv.read_u16().await? as usize;
                ensure!(len <= MAX_DATA, "invalid terminal frame");
                if len == 0 {
                    let rows = recv.read_u16().await?;
                    let cols = recv.read_u16().await?;
                    self.master.0.resize(size(rows, cols)?)?;
                } else {
                    let mut buf = vec![0; len];
                    recv.read_exact(&mut buf).await?;
                    let mut rest = &buf[..];
                    while !rest.is_empty() {
                        let n = fd.write_with(|f| Ok(rustix::io::write(f, rest)?)).await?;
                        ensure!(n > 0, "terminal closed");
                        rest = &rest[n..];
                    }
                }
            }
        };
        let outgoing = async {
            let mut buf = vec![0u8; MAX_DATA + 2];
            loop {
                let n = match fd
                    .read_with(|f| Ok(rustix::io::read(f, &mut buf[2..])?))
                    .await
                {
                    Ok(0) => break,
                    Err(e) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
                        break;
                    }
                    result => result?,
                };
                buf[..2].copy_from_slice(&(n as u16).to_be_bytes());
                send.write_all(&buf[..n + 2]).await?;
            }
            let status = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if let Some(status) = self.child.0.as_mut().unwrap().try_wait()? {
                        self.child.0.take();
                        return Ok::<_, std::io::Error>(status.exit_code());
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await??;
            send.write_u16(0).await?;
            send.write_u32(status).await?;
            send.flush().await?;
            Ok::<_, anyhow::Error>(())
        };
        tokio::select! {r=incoming=>r,r=outgoing=>r}
    }
}

#[tokio::test]
async fn tunnel_uses_account_login_files_in_a_clean_environment() -> Result<()> {
    use nix::unistd::{User, geteuid};
    for (shell, rc) in [("/bin/zsh", ".zshrc"), ("/bin/bash", ".bashrc")] {
        let home = tempfile::tempdir()?;
        let mut account = User::from_uid(geteuid())?.unwrap();
        account.dir = home.path().to_owned();
        account.shell = shell.into();
        if shell == "/bin/zsh" {
            // Ubuntu's global compinit can ask about runner-owned completion
            // directories before .zshrc. This fixture has no person to answer.
            std::fs::write(home.path().join(".zshenv"), "skip_global_compinit=1\n")?;
        } else {
            std::fs::write(home.path().join(".bash_profile"), ". ~/.bashrc\n")?;
        }
        std::fs::write(
            home.path().join(rc),
            "if [ -t 0 ] && [ -t 1 ] && [ \"$PWD\" = \"$HOME\" ]; then exit 17; fi\nexit 16\n",
        )?;
        let command = login_command(account)?;
        assert!(command.get_env("GENT_HOME").is_none());
        let pair = portable_pty::native_pty_system().openpty(size(24, 80)?)?;
        let mut child = Child(Some(pair.slave.spawn_command(command)?));
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = child.0.as_mut().unwrap().try_wait()? {
                    return Ok::<_, std::io::Error>(status.exit_code());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .with_context(|| format!("{shell} did not finish the {rc} fixture"))??;
        assert_eq!(result, 17, "{shell} did not run {rc}");
    }
    Ok(())
}
