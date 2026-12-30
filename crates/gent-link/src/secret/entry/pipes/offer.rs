//! The agent can supply an authorized local value with its existing OS
//! access. The connector cannot run a command or open a path on its behalf.
//! A single local producer seals to a transient key before the Inbox card
//! exists. Only the native helper can re-seal for the claiming Desktop.
use super::*;
use std::io::Read;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
};
use zeroize::Zeroizing;

fn socket(home: &Path, id: &str) -> PathBuf {
    // Leave room for long home directories in sockaddr_un. The full ID
    // and one-use key are verified independently of the filesystem name.
    home.join(format!(".peek-{}", &id[20..]))
}

fn peer(io: &UnixStream) -> Result<()> {
    ensure!(
        io.peer_cred()?.uid() == rustix::process::geteuid().as_raw(),
        "wrong viewer user"
    );
    Ok(())
}

pub(super) fn check(bytes: &[u8]) -> Result<()> {
    ensure!(
        (1..=MAX_SECRET_BYTES).contains(&bytes.len())
            && !bytes.contains(&0)
            && std::str::from_utf8(bytes).is_ok(),
        "expected 1–32768 bytes of UTF-8 text without NUL"
    );
    Ok(())
}

pub(crate) async fn supply(home: &Path, id: &str, input: Option<&Path>) -> Result<Value> {
    issued(id)?;
    gent_daemon::recovery::ensure_active(home)?;
    let job = Job::read(home, id).context("no local private offer")?;
    ensure!(
        job.id == id && job.state == Phase::AwaitingSource && now()? < job.expires,
        "private offer unavailable"
    );
    let key = super::super::super::parse_recipient(
        job.input_key
            .as_deref()
            .context("private offer unavailable")?,
    )?;
    let value = if let Some(path) = input {
        files::read(path, MAX_SECRET_BYTES, true)?
    } else {
        // A terminal could echo input and a redirected regular file would
        // bypass the private-mode checks made by --input.
        ensure!(
            rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(std::io::stdin())?.st_mode)
                == rustix::fs::FileType::Fifo,
            "use a private pipe or --input FILE"
        );
        let mut data = Zeroizing::new(Vec::with_capacity(MAX_SECRET_BYTES + 1));
        std::io::stdin()
            .lock()
            .take((MAX_SECRET_BYTES + 1) as u64)
            .read_to_end(&mut data)?;
        data
    };
    check(&value)?;
    let armor = String::from_utf8(seal_bytes(&key, &value)?)?;
    drop(value);
    ensure!(now()? < job.expires, "private offer expired");
    timeout(Duration::from_secs(8), async {
        let mut io = UnixStream::connect(socket(home, id)).await?;
        peer(&io)?;
        private::send(&mut io, &(id, armor)).await?;
        ensure!(io.read_u8().await? == 1, "private offer unconfirmed");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("private offer unconfirmed")??;
    Ok(json!({"state":"accepted","request_id":id}))
}

struct Bound(PathBuf, u64);
impl Drop for Bound {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.0)
            .is_ok_and(|m| m.file_type().is_socket() && m.ino() == self.1)
        {
            let _ = fs::remove_file(&self.0);
        }
    }
}

pub(super) struct Supplied(x25519::Identity, String);
impl Supplied {
    pub(super) fn open(self) -> Result<Zeroizing<Vec<u8>>> {
        open(&self.0, self.1.as_bytes())
    }
}

pub(super) async fn receive(
    home: &Path,
    job: &mut Job,
    started: &mut Option<tokio::sync::oneshot::Sender<()>>,
) -> Result<Supplied> {
    job.stage = Stage::LocalSource;
    let path = socket(home, &job.id);
    let listener = UnixListener::bind(&path)?;
    let _bound = Bound(path.clone(), fs::symlink_metadata(&path)?.ino());
    let key = x25519::Identity::generate();
    job.input_key = Some(key.to_public().to_string());
    job.state = Phase::AwaitingSource;
    job.save(home)?;
    drop(started.take());
    let (mut io, _) = listener.accept().await?;
    drop(listener);
    peer(&io)?;
    let (id, armor): (String, String) =
        timeout(Duration::from_secs(5), private::read(&mut io)).await??;
    ensure!(
        id == job.id && now()? < job.expires,
        "private offer changed"
    );
    job.input_key = None;
    job.state = Phase::Starting;
    job.save(home)?;
    io.write_u8(1).await?;
    Ok(Supplied(key, armor))
}
