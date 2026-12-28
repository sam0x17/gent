//! A negotiated substream per SSH client. The terminal and agent share the
//! lifetime of exactly one authenticated Gent stream, even on a shared route.
//! Socket names and the agent environment never travel over the link.
use anyhow::{Context, Result, bail, ensure};
use std::{
    future::{Future, poll_fn},
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_util::compat::{Compat, FuturesAsyncReadCompatExt, TokioAsyncReadCompatExt};
use yamux::{Config, Connection, Mode, Stream};
mod protocol;

pub(crate) const FORWARD: u8 = 2;
const CHANNELS: usize = 8;
const HANDSHAKE: Duration = Duration::from_secs(5);

pub(crate) fn confirmed(mode: u8) -> Result<bool> {
    match mode {
        1 => Ok(false),
        FORWARD => Ok(true),
        _ => bail!("terminal not confirmed"),
    }
}

fn config() -> Config {
    let mut cfg = Config::default();
    // Allow room for stream shutdown messages while clients reconnect.
    cfg.set_max_num_streams(1 + 2 * CHANNELS)
        .set_max_connection_receive_window(Some(5 * 1024 * 1024));
    cfg
}

pub struct Forwarding(JoinHandle<Result<()>>);
impl Drop for Forwarding {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone)]
pub(crate) struct Source {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Source {
    pub(super) async fn local() -> Option<Self> {
        // A rolling upgrade must never turn forwarding back on for an opted-out source.
        if std::env::var_os("GENT_SHELL_NO_AGENT").is_some()
            || std::env::var_os("GENT_TUNNEL_NO_AGENT").is_some()
        {
            return None;
        }
        Self::available(Path::new(&std::env::var_os("SSH_AUTH_SOCK")?)).await
    }

    async fn available(path: &Path) -> Option<Self> {
        let agent = Self::at(path)?;
        // A dead agent can leave its socket behind. Probe without requesting
        // identities, and let the user open a plain terminal if it is busy.
        timeout(Duration::from_millis(250), UnixStream::connect(&agent.path))
            .await
            .ok()?
            .ok()?;
        agent.unchanged().then_some(agent)
    }

    pub(crate) fn at(path: &Path) -> Option<Self> {
        if !path.is_absolute() {
            return None;
        }
        let path = path.canonicalize().ok()?;
        let meta = path.symlink_metadata().ok()?;
        if !meta.file_type().is_socket() || meta.uid() != nix::unistd::geteuid().as_raw() {
            return None;
        }
        Some(Self {
            path,
            device: meta.dev(),
            inode: meta.ino(),
        })
    }

    pub(super) fn unchanged(&self) -> bool {
        self.path.symlink_metadata().is_ok_and(|m| {
            m.file_type().is_socket() && m.dev() == self.device && m.ino() == self.inode
        })
    }

    pub(super) fn attach(self, socket: UnixStream) -> Result<(UnixStream, Forwarding)> {
        let (app, bridge) = UnixStream::pair()?;
        Ok((app, Forwarding(tokio::spawn(self.run(socket, bridge)))))
    }

    async fn run(self, socket: UnixStream, mut terminal: UnixStream) -> Result<()> {
        let mut mux = Connection::new(socket.compat(), config(), Mode::Client);
        let mut tty = poll_fn(|cx| mux.poll_new_outbound(cx)).await?.compat();
        // Open the terminal channel even when the shell speaks first.
        tty.write_u8(1).await?;
        let (mut r, mut w) = terminal.split();
        let (mut input, mut output) = tokio::io::split(tty);
        let mut clients = JoinSet::new();
        let upstream = tokio::io::copy(&mut r, &mut output);
        let downstream = tokio::io::copy(&mut input, &mut w);
        tokio::pin!(upstream, downstream);
        loop {
            tokio::select! {
                _=&mut upstream=>break,
                _=&mut downstream=>break,
                Some(_)=clients.join_next()=>{},
                next=poll_fn(|cx| mux.poll_next_inbound(cx))=>{
                    let Some(Ok(channel)) = next else {
                        // A normal close can arrive in the same read as exit.
                        clients.abort_all();
                        let _=timeout(HANDSHAKE, &mut downstream).await;
                        break;
                    };
                    if clients.len()<CHANNELS {
                        let source=self.clone();
                        clients.spawn(async move {
                            if source.unchanged() {
                                let local=timeout(HANDSHAKE, UnixStream::connect(&source.path)).await??;
                                if source.unchanged() {
                                    protocol::serve(channel.compat(),local).await?;
                                }
                            }
                            Ok::<_,anyhow::Error>(())
                        });
                    }
                }
            }
        }
        Ok(())
    }
}

// Keep a short path even on macOS. A new owner-only directory and socket
// belong to the session and are removed on exit, cancellation or revocation.
pub(crate) async fn host<T, F, R>(wire: T, launch: F) -> Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(Compat<Stream>, PathBuf) -> R,
    R: Future<Output = Result<()>>,
{
    let mut mux = Connection::new(wire.compat(), config(), Mode::Server);
    let stream = timeout(HANDSHAKE, poll_fn(|cx| mux.poll_next_inbound(cx)))
        .await?
        .context("missing terminal stream")??;
    let mut tty = stream.compat();
    let dir = tempfile::Builder::new()
        .prefix("gent-agent-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let path = dir.path().join("agent");
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let shell = async move {
        ensure!(
            timeout(HANDSHAKE, tty.read_u8()).await?? == 1,
            "invalid terminal stream"
        );
        launch(tty, path).await
    };
    tokio::pin!(shell);
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            done=&mut shell=>{done?;break;},
            Some(_)=clients.join_next()=>{},
            incoming=listener.accept(),if clients.len()<CHANNELS=>{
                let (mut local,_)=incoming?;
                let mut channel=timeout(HANDSHAKE,poll_fn(|cx| mux.poll_new_outbound(cx))).await??.compat();
                clients.spawn(async move {
                    // SSH agents are request/reply connections. Release the
                    // stream immediately if either application disappears.
                    let (mut reader,mut writer)=local.split();
                    let (mut rx,mut tx)=tokio::io::split(&mut channel);
                    tokio::select! {
                        _=tokio::io::copy(&mut reader,&mut tx)=>{},
                        _=tokio::io::copy(&mut rx,&mut writer)=>{},
                    }
                });
            }
            _=poll_fn(|cx| mux.poll_next_inbound(cx))=>bail!("terminal connection closed"),
        }
    }
    drop(listener);
    drop(dir);
    clients.abort_all();
    timeout(HANDSHAKE, poll_fn(|cx| mux.poll_close(cx))).await??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tunnel_agent_ignores_stale_or_replaced_sockets() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("agent");
        let listener = UnixListener::bind(&path)?;
        let source = Source::available(&path).await.unwrap();
        std::fs::remove_file(&path)?;
        let replacement = UnixListener::bind(&path)?;
        assert!(!source.unchanged());
        drop((replacement, listener));
        assert!(Source::available(&path).await.is_none());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires OpenSSH client tools"]
    async fn tunnel_agent_openssh_interop() -> Result<()> {
        use tokio::process::Command;
        // Use a new empty agent. Neither process inherits the developer's
        // socket or any settings for identities or external providers.
        let home = tempfile::tempdir_in("/tmp")?;
        let path = home.path().join("empty");
        let mut agent = Command::new("ssh-agent")
            .env_clear()
            .args(["-D", "-a"])
            .arg(&path)
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let source = timeout(HANDSHAKE, async {
            loop {
                if let Some(source) = Source::available(&path).await {
                    return source;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let (a, b) = UnixStream::pair()?;
        let (_tty, _guard) = source.attach(a)?;
        let session = host(b, |stream, remote| async move {
            let _keep_open = stream;
            assert_ne!(remote, path);
            for _ in 0..(CHANNELS * 2) {
                let output = Command::new("ssh-add")
                    .arg("-l")
                    .env_clear()
                    .env("SSH_AUTH_SOCK", &remote)
                    .kill_on_drop(true)
                    .output()
                    .await?;
                assert_eq!(output.status.code(), Some(1));
                assert!(String::from_utf8_lossy(&output.stdout).contains("no identities"));
            }
            Ok(())
        });
        timeout(Duration::from_secs(10), session).await??;
        agent.kill().await?;
        Ok(())
    }

    #[tokio::test]
    async fn tunnel_agent_channels_stay_independent_and_close_with_terminal() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("source");
        assert!(Source::at(home.path()).is_none());
        let agent = UnixListener::bind(&path)?;
        let source = Source::at(&path).unwrap();
        let (a, b) = UnixStream::pair()?;
        let (mut tty, _guard) = source.attach(a)?;
        let session = host(b, |mut stream, remote| async move {
            let mut first = UnixStream::connect(&remote).await?;
            let mut second = UnixStream::connect(&remote).await?;
            let query = [0, 0, 0, 1, 11];
            first.write_all(&query).await?;
            let (mut one, _) = agent.accept().await?;
            let mut request = [0; 5];
            one.read_exact(&mut request).await?;
            assert_eq!(request, query);
            // One outstanding confirmation must not block another SSH
            // connection or the interactive terminal.
            second.write_all(&[0, 0, 0, 1, 19]).await?;
            second.write_all(&query).await?;
            let (mut two, _) = agent.accept().await?;
            two.read_exact(&mut request).await?;
            assert_eq!(request, query);
            second.read_exact(&mut request).await?;
            assert_eq!(request, [0, 0, 0, 1, 5]);
            let reply = [0, 0, 0, 5, 12, 0, 0, 0, 0];
            two.write_all(&reply).await?;
            let mut read = [0; 9];
            second.read_exact(&mut read).await?;
            assert_eq!(read, reply);
            stream.write_all(b"terminal").await?;
            assert_eq!(stream.read_u8().await?, 42);
            Ok(())
        });
        let consumer = async {
            let mut bytes = [0; 8];
            tty.read_exact(&mut bytes).await?;
            assert_eq!(&bytes, b"terminal");
            tty.write_u8(42).await?;
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(6), async {
            tokio::try_join!(session, consumer)
        })
        .await??;
        Ok(())
    }
}
