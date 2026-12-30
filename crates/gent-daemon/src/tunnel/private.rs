//! One authenticated Shell stream, one child, one private pipe. No PTY,
//! agent forwarding, shell interpolation, inherited input or fallback to text.
use age::x25519;
use anyhow::{Context, Result, ensure};
use gent_protocol::secret_handoff::{EntryPrompt, MAX_ARMOR_BYTES, MAX_SECRET_BYTES};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::{Child, Command},
    time::timeout,
};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Start {
    Consume {
        command: Vec<String>,
        login_host: Option<String>,
        newline: bool,
    },
    Produce {
        command: Vec<String>,
        public_key: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Ready {
        public_key: String,
        url: Option<String>,
    },
    Finished {
        success: bool,
    },
    Sealed {
        armor: String,
    },
    Failed,
}

pub async fn send(w: &mut (impl AsyncWrite + Unpin), value: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(value)?;
    ensure!(data.len() <= MAX_ARMOR_BYTES * 2, "private frame too large");
    w.write_u32(data.len() as u32).await?;
    w.write_all(&data).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read<T: DeserializeOwned>(r: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    let n = r.read_u32().await? as usize;
    ensure!(
        (1..=MAX_ARMOR_BYTES * 2).contains(&n),
        "invalid private frame"
    );
    let mut buf = vec![0; n];
    r.read_exact(&mut buf).await?;
    serde_json::from_slice(&buf).map_err(|_| anyhow::anyhow!("invalid private frame"))
}

pub fn valid_command(cmd: &[String]) -> bool {
    (1..=128).contains(&cmd.len())
        && cmd.iter().map(String::len).sum::<usize>() <= 16384
        && cmd.iter().all(|s| !s.contains('\0'))
        && Path::new(&cmd[0]).is_absolute()
        && cmd[0].len() <= 512
        && cmd[0].bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}

// A child that has not yet been reaped still owns its process group.
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, kill_process_group};
        if let Some(pid) = self.0.id().and_then(|id| Pid::from_raw(id as i32)) {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

fn start(cmd: Vec<String>, input: bool, link: bool) -> Result<Running> {
    use nix::unistd::{User, geteuid};
    ensure!(valid_command(&cmd), "invalid command");
    let user = User::from_uid(geteuid())?.context("no account")?;
    let home = if cfg!(test) {
        Path::new("/")
    } else {
        &user.dir
    };
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..])
        .env_clear()
        .current_dir(home)
        .env("USER", &user.name)
        .env("LOGNAME", &user.name)
        .env("HOME", home)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin")
        .env(
            "LANG",
            if cfg!(target_os = "macos") {
                "en_US.UTF-8"
            } else {
                "C.UTF-8"
            },
        )
        .process_group(0)
        .kill_on_drop(true)
        .stdin(if input { Stdio::piped() } else { Stdio::null() })
        .stdout(if !input || link {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(if link { Stdio::piped() } else { Stdio::null() });
    Ok(Running(c.spawn()?))
}

// Only a complete pre-input link on the explicitly selected host may be
// published. No other child output is forwarded, even on error.
pub fn public_link(token: &str, host: &str) -> bool {
    reqwest::Url::parse(token).is_ok_and(|u| u.host_str() == Some(host) && u.port().is_none())
        && EntryPrompt {
            message: None,
            url: Some(token.into()),
        }
        .valid()
}

async fn link(stream: impl AsyncRead + Unpin, host: &str) -> Option<String> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut source = BufReader::new(stream.take(65537));
    let mut line = Zeroizing::new(Vec::new());
    while source.read_until(b'\n', &mut line).await.ok()? > 0 {
        if !line.ends_with(b"\n") {
            break;
        }
        let token = std::str::from_utf8(&line).ok()?.trim_ascii();
        if public_link(token, host) {
            return Some(token.into());
        }
        line.clear();
    }
    None
}

async fn login(child: &mut Child, host: &str) -> Result<String> {
    let stdout = child.stdout.as_mut().context("missing pipe")?;
    let stderr = child.stderr.as_mut().context("missing pipe")?;
    let a = link(stdout, host);
    let b = link(stderr, host);
    tokio::pin!(a, b);
    let found = tokio::select! {
        v=&mut a=>match v{Some(v)=>Some(v),None=>b.await},
        v=&mut b=>match v{Some(v)=>Some(v),None=>a.await},
    };
    found.context("no expected public sign-in link")
}

async fn consume(
    child: &mut Child,
    mut stdin: tokio::process::ChildStdin,
    newline: bool,
    armor: String,
    key: x25519::Identity,
) -> Result<Reply> {
    ensure!(
        crate::store::secret_handoff::valid_armor(armor.as_bytes()),
        "invalid envelope"
    );
    let bytes = Zeroizing::new(age::decrypt(&key, armor.as_bytes())?);
    ensure!(
        !bytes.is_empty()
            && bytes.len() <= MAX_SECRET_BYTES
            && bytes.iter().all(|b| (32..=126).contains(b)),
        "invalid private input"
    );
    stdin.write_all(&bytes).await?;
    if newline {
        stdin.write_all(b"\n").await?
    }
    drop(stdin);
    Ok(Reply::Finished {
        success: child.wait().await?.success(),
    })
}

async fn drain(s: Option<impl AsyncRead + Unpin>) -> Result<()> {
    if let Some(mut s) = s {
        tokio::io::copy(&mut s, &mut tokio::io::sink()).await?;
    }
    Ok(())
}

// Reject low-order points before asking age to wrap a file key, as in
// the native presenter. Parsing alone does not check for them in age 0.11.
fn recipient(encoded: &str) -> Result<x25519::Recipient> {
    use bech32::FromBase32;
    use ring::{agreement, rand::SystemRandom};
    ensure!(encoded.len() <= 128, "invalid recipient");
    let key = encoded.parse().ok().context("invalid recipient")?;
    let (_, words, _) = bech32::decode(encoded)?;
    let point =
        agreement::UnparsedPublicKey::new(&agreement::X25519, Vec::<u8>::from_base32(&words)?);
    let probe = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &SystemRandom::new())
        .ok()
        .context("recipient check")?;
    agreement::agree_ephemeral(probe, &point, |_| ())
        .ok()
        .context("invalid recipient")?;
    Ok(key)
}

async fn run(r: &mut (impl AsyncRead + Unpin), w: &mut (impl AsyncWrite + Unpin)) -> Result<Reply> {
    match timeout(Duration::from_secs(10), read::<Start>(r)).await?? {
        Start::Consume {
            command,
            login_host,
            newline,
        } => {
            let mut child = start(command, true, login_host.is_some())?;
            let key = x25519::Identity::generate();
            let url = if let Some(host) = login_host {
                Some(tokio::select! {
                    _ = r.read_u8() => anyhow::bail!("closed"),
                    link = timeout(Duration::from_secs(45), login(&mut child.0, &host)) => link??,
                })
            } else {
                None
            };
            ensure!(child.0.try_wait()?.is_none(), "command ended");
            send(
                w,
                &Reply::Ready {
                    public_key: key.to_public().to_string(),
                    url,
                },
            )
            .await?;
            // Child::wait closes an attached stdin even when its future
            // loses the select. Keep the pipe alive until the single write.
            let stdin = child.0.stdin.take().context("missing input")?;
            let stdout = child.0.stdout.take();
            let stderr = child.0.stderr.take();
            let work = async {
                let armor = tokio::select! {
                    _=child.0.wait()=>anyhow::bail!("command ended"),
                    value=read::<String>(r)=>value?,
                };
                tokio::select! {
                    _=r.read_u8()=>anyhow::bail!("closed"),
                    result=consume(&mut child.0,stdin,newline,armor,key)=>result,
                }
            };
            tokio::select! {
                result=work=>result,
                _=async{let _=tokio::join!(drain(stdout),drain(stderr)); std::future::pending::<()>().await;}=>unreachable!()
            }
        }
        Start::Produce {
            command,
            public_key,
        } => {
            let key = recipient(&public_key)?;
            let mut child = start(command, false, false)?;
            let work = async {
                let mut output = Zeroizing::new(Vec::with_capacity(MAX_SECRET_BYTES + 1));
                child
                    .0
                    .stdout
                    .take()
                    .context("missing output")?
                    .take((MAX_SECRET_BYTES + 1) as u64)
                    .read_to_end(&mut output)
                    .await?;
                ensure!(
                    (1..=MAX_SECRET_BYTES).contains(&output.len())
                        && child.0.wait().await?.success(),
                    "no private result"
                );
                Ok(Reply::Sealed {
                    armor: age::encrypt_and_armor(&key, &output)?,
                })
            };
            tokio::select! {_=r.read_u8()=>anyhow::bail!("closed"),result=work=>result}
        }
    }
}

pub(crate) async fn serve(
    r: &mut (impl AsyncRead + Unpin),
    w: &mut (impl AsyncWrite + Unpin),
) -> Result<()> {
    let reply = timeout(Duration::from_secs(360), run(r, w))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Reply::Failed);
    send(w, &reply).await
}
