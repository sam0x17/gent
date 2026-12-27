use super::*;
use crate::{managed_file::Snapshot, mcp::binding};

fn destination(home: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(
        !path.as_os_str().is_empty()
            && !path.components().any(|c| matches!(c, Component::ParentDir)),
        "choose a new directory without .. components"
    );
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        let user = PathBuf::from(std::env::var_os("HOME").context("destination home is missing")?);
        user.join(path.strip_prefix("~").unwrap_or(path))
    };
    let parent = path
        .parent()
        .context("missing parent directory")?
        .canonicalize()
        .context("the destination parent directory must exist")?;
    let dest = parent.join(path.file_name().context("choose a new directory")?);
    ensure!(
        !dest.starts_with(home.canonicalize()?),
        "choose a project directory outside Gent state"
    );
    match dest.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(dest),
        Err(e) => Err(e.into()),
        Ok(_) => bail!("destination already exists; nothing was overwritten"),
    }
}

#[derive(Serialize, Deserialize)]
struct Pending {
    digest: String,
    binding: PathBuf,
    credential_hash: String,
    directory: PathBuf,
    quip_sessions: usize,
}

fn journal(home: &Path, id: Uuid) -> Result<Snapshot> {
    let folder = home.join("chat-moves");
    config::private_dir(&folder)?;
    let saved = Snapshot::read(&folder.join(format!("{id}.json")))?;
    saved.private()?;
    Ok(saved)
}

fn activate(home: &Path, transfer: Uuid, release: Value, pending: &Pending) -> Result<Value> {
    ensure!(
        release["step"]["transfer"] == transfer.to_string()
            && release["step"]["snapshot"] == pending.digest
            && pending.directory.is_dir(),
        "move receipt does not match the staged directory"
    );
    let mut result = rpc(
        home,
        Migration::Activate {
            release,
            credential_hash: pending.credential_hash.clone(),
        },
    )?;
    result["directory"] = json!(pending.directory);
    result["quip_sessions"] = json!(pending.quip_sessions);
    result["transfer"] = json!(transfer);
    if pending.binding.starts_with(home.join("migrated-bindings")) {
        result["binding"] = json!(pending.binding);
    }
    Ok(result)
}

pub(super) fn receive(home: &Path, input: &mut impl Read, out: &mut impl Write) -> Result<Value> {
    let start: Start = read(input)?;
    let Start::Move {
        transfer,
        destination: path,
        snapshot,
        association,
        dry_run,
        bytes,
    } = start
    else {
        let Start::Resume { transfer, release } = start else {
            unreachable!()
        };
        let saved = journal(home, transfer)?;
        let pending: Pending = serde_json::from_str(
            saved
                .text
                .as_deref()
                .context("missing destination move record")?,
        )?;
        let key = Snapshot::read(&pending.binding)?;
        key.private()?;
        let credential = key
            .text
            .as_deref()
            .context("missing destination binding")?
            .trim();
        binding::verify_existing_scope(&pending.binding, &config::load(home)?, credential)?;
        ensure!(
            format!("{:x}", Sha256::digest(credential)) == pending.credential_hash,
            "destination binding changed"
        );
        key.verify()?;
        return activate(home, transfer, release, &pending);
    };
    let directory = destination(home, &path)?;
    let check = || {
        rpc(
            home,
            Migration::Check {
                snapshot: snapshot.clone(),
            },
        )
    };
    let digest = check()?["digest"]
        .as_str()
        .context("missing destination verification")?
        .to_owned();
    let runtime = tokio::runtime::Handle::current();
    let target = runtime.block_on(Target::check(home, &association, &directory, transfer))?;
    send(out, &Frame::Ready(digest.clone()))?;
    if dry_run {
        return Ok(Value::Null);
    }
    let stage = tempfile::Builder::new()
        .prefix(".gent-move-")
        .tempdir_in(directory.parent().unwrap())?;
    let project = stage.path().join("project");
    let exports = stage.path().join("exports");
    config::private_dir(&project)?;
    config::private_dir(&exports)?;
    tree::receive(input, &project, bytes)?;
    let size = read(input)?;
    tree::receive(input, &exports, size)?;
    send(
        out,
        &Frame::Progress("3 Verifying the destination copy".into()),
    )?;
    check()?;
    let saved = journal(home, transfer)?;
    ensure!(saved.text.is_none(), "move ID already exists");
    tree::publish(&project, &directory)?;
    let quip_sessions = association.sessions.len();
    let import = target.import(home, &association, &exports, &directory, |i| {
        let message = format!("3 Importing Quip conversation {i} of {quip_sessions}");
        send(out, &Frame::Progress(message))
    });
    let (opened, binding) = runtime.block_on(import).context(
        "project copied but chat import failed; the source is still active. Inspect the new directory and any imported Quip chats before retrying"
    )?;
    let pending = Pending {
        digest,
        binding,
        directory,
        quip_sessions,
        credential_hash: format!("{:x}", Sha256::digest(opened.credential.as_bytes())),
    };
    saved.write(&serde_json::to_string(&pending)?)?;
    check()?;
    send(out, &Frame::Staged)?;
    let release = read(input)?;
    let result = activate(home, transfer, release, &pending)?;
    drop(opened);
    Ok(result)
}
