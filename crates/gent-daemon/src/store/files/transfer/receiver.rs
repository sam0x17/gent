//! The persisted reservation identifies one partial file. Data is synced before
//! advancing the caller's checkpoint. Uncommitted disk writes are replayed by
//! comparison, so retry never truncates an existing file.
use super::{
    DestinationChanged, Identity, MAX_RANGE, ReverifyReceiver, Stamp, basename,
    commitment::Commitment, range_end,
};
use crate::store::files::host::{agent_directory, directory, existing_directory, owned_regular};
use anyhow::{Context, Result, bail, ensure};
use rustix::{
    fs::{
        AtFlags, Mode, OFlags, RenameFlags, XattrFlags, fgetxattr, fsetxattr, fstatvfs, openat,
        renameat_with, statat, unlinkat,
    },
    io::Errno,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    os::unix::fs::{FileExt, MetadataExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const OWNER: &str = "user.gent.direct-reservation";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReceiverFile {
    pub offset: u64,
    pub reservation: String,
    name: String,
    size: u64,
    directory: Identity,
    inode: Identity,
    stamp: Stamp,
    prefix: Commitment,
}

pub(crate) struct VerifiedReceiver {
    pub checkpoint: ReceiverFile,
    stamp: Stamp,
    published: bool,
}

fn publication_path_error(error: anyhow::Error) -> anyhow::Error {
    let errno = error.downcast_ref::<Errno>().copied();
    #[cfg(target_os = "macos")]
    let no_attribute = errno == Some(Errno::NOATTR);
    #[cfg(not(target_os = "macos"))]
    let no_attribute = errno == Some(Errno::NODATA);
    if matches!(
        errno,
        Some(
            Errno::NOENT | Errno::LOOP | Errno::NOTDIR | Errno::ISDIR | Errno::EXIST | Errno::RANGE
        )
    ) || no_attribute
        || (errno.is_none() && error.downcast_ref::<std::io::Error>().is_none())
    {
        error.context(DestinationChanged(
            "direct file destination changed or already exists",
        ))
    } else {
        error
    }
}

fn slot(home: &Path, agent: &str, message: &str, create: bool) -> Result<(File, PathBuf)> {
    ensure!(
        Uuid::parse_str(message).is_ok_and(|id| !id.is_nil() && id.to_string() == message),
        "invalid transfer message ID"
    );
    let child = if create {
        directory
    } else {
        existing_directory
    };
    let agent_dir = agent_directory(home, agent, child)?;
    let export = child(&agent_dir, "inbox")?;
    let dir = child(&export, message)?;
    Ok((
        dir,
        home.join("files").join(agent).join("inbox").join(message),
    ))
}

fn missing(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Errno>() == Some(&Errno::NOENT)
}

fn temporary(name: &str, reservation: &str) -> Result<String> {
    basename(name)?;
    ensure!(
        Uuid::parse_str(reservation).is_ok_and(|id| !id.is_nil() && id.to_string() == reservation),
        "invalid direct file reservation"
    );
    let tmp = format!(".gent-direct-{reservation}.part");
    ensure!(
        !name.eq_ignore_ascii_case(&tmp) && !name.eq_ignore_ascii_case(&recovery(reservation)),
        "reserved direct file name"
    );
    Ok(tmp)
}

fn recovery(reservation: &str) -> String {
    format!(".gent-direct-{reservation}.remove")
}

fn exists(dir: &File, name: &str) -> Result<bool> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn marked_file(dir: &File, name: &str, reservation: &str, access: OFlags) -> Result<File> {
    let file = owned_regular(dir, name, access)?;
    ensure!(
        file.metadata()?.mode() & 0o077 == 0,
        "direct file must be private"
    );
    let mut owner = [0; 36];
    let n = fgetxattr(&file, OWNER, &mut owner).context("direct file reservation missing")?;
    ensure!(
        &owner[..n] == reservation.as_bytes(),
        "direct file reservation changed"
    );
    Ok(file)
}

fn enough_space(dir: &File, bytes: u64) -> Result<()> {
    let stats = fstatvfs(dir)?;
    let available = u128::from(stats.f_bavail) * u128::from(stats.f_frsize);
    ensure!(
        u128::from(bytes) <= available,
        "insufficient free space for direct file"
    );
    Ok(())
}

fn mark_empty(file: &File, reservation: &str) -> Result<()> {
    fsetxattr(file, OWNER, reservation.as_bytes(), XattrFlags::CREATE)
        .context("direct file filesystem must support private reservation attributes")?;
    file.sync_all()?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn install_unnamed(dir: &File, tmp: &str, reservation: &str) -> Result<bool> {
    use rustix::fs::{CWD, linkat};
    use std::os::fd::AsRawFd;

    let file = match openat(
        dir,
        ".",
        OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    ) {
        Ok(fd) => File::from(fd),
        Err(
            Errno::OPNOTSUPP
            | Errno::INVAL
            | Errno::ISDIR
            | Errno::NOENT
            | Errno::PERM
            | Errno::ACCESS,
        ) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    mark_empty(&file, reservation)?;
    // Link our open inode after marking it. A process exit before the link
    // discards the anonymous inode. procfs permits this without capabilities.
    let fd = format!("/proc/self/fd/{}", file.as_raw_fd());
    match linkat(CWD, &fd, dir, tmp, AtFlags::SYMLINK_FOLLOW) {
        Ok(()) => Ok(true),
        Err(Errno::NOENT | Errno::ACCESS | Errno::PERM) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn create_marked(dir: &File, tmp: &str, reservation: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    if install_unnamed(dir, tmp, reservation)? {
        dir.sync_all()?;
        return Ok(());
    }
    // Install the reservation marker before exposing the recoverable name.
    // A crash before this rename can leave only an empty setup inode.
    let setup = format!(".gent-direct-{}.setup", Uuid::new_v4());
    let file = File::from(openat(
        dir,
        &setup,
        OFlags::CREATE | OFlags::EXCL | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?);
    let result = (|| -> Result<()> {
        mark_empty(&file, reservation)?;
        renameat_with(dir, &setup, dir, tmp, RenameFlags::NOREPLACE)?;
        Ok(())
    })();
    if result.is_err() {
        let identity = Identity::of(&file)?;
        if owned_regular(dir, &setup, OFlags::RDONLY)
            .and_then(|current| Identity::of(&current))
            .is_ok_and(|current| current == identity)
        {
            unlinkat(dir, &setup, AtFlags::empty())?;
            dir.sync_all()?;
        }
    }
    result?;
    dir.sync_all()?;
    Ok(())
}

pub(crate) fn create_receiver(
    home: &Path,
    agent: &str,
    message: &str,
    name: &str,
    size: u64,
    reservation: &str,
) -> Result<ReceiverFile> {
    let tmp = temporary(name, reservation)?;
    let (dir, _) = slot(home, agent, message, true)?;
    dir.try_lock().map_err(std::io::Error::from)?;
    let file = if exists(&dir, name)? {
        // An empty file can publish before the first checkpoint is persisted.
        ensure!(
            size == 0 && !exists(&dir, &tmp)?,
            "direct file export destination already exists"
        );
        marked_file(&dir, name, reservation, OFlags::RDONLY)
            .context("direct file export destination already exists")?
    } else {
        if !exists(&dir, &tmp)? {
            enough_space(&dir, size)?;
            create_marked(&dir, &tmp, reservation)?;
        }
        marked_file(&dir, &tmp, reservation, OFlags::RDONLY)?
    };
    let stamp = Stamp::of(&file.metadata()?);
    ensure!(
        stamp.bytes <= size.min(MAX_RANGE as u64),
        "initial file exceeds first range"
    );
    enough_space(&dir, size - stamp.bytes)?;
    // Recover a crash after creation or the first range but before DB commit.
    dir.sync_all()?;
    Ok(ReceiverFile {
        offset: 0,
        reservation: reservation.to_owned(),
        name: name.to_owned(),
        size,
        directory: Identity::of(&dir)?,
        inode: Identity::of(&file)?,
        stamp,
        prefix: Commitment::default(),
    })
}

impl ReceiverFile {
    fn directory(&self, home: &Path, agent: &str, message: &str) -> Result<(File, PathBuf)> {
        let (dir, path) = slot(home, agent, message, false)?;
        ensure!(
            self.directory == Identity::of(&dir)?,
            "direct file export directory changed"
        );
        Ok((dir, path))
    }

    fn open(&self, dir: &File, name: &str, access: OFlags) -> Result<File> {
        let file = marked_file(dir, name, &self.reservation, access)?;
        ensure!(
            self.inode == Identity::of(&file)?,
            "direct file identity changed"
        );
        Ok(file)
    }
}

pub(crate) fn append_range(
    home: &Path,
    agent: &str,
    message: &str,
    state: &ReceiverFile,
    data: &[u8],
) -> Result<ReceiverFile> {
    ensure!(!data.is_empty(), "empty direct file range");
    let end = range_end(state.offset, data.len(), state.size)?;
    let tmp = temporary(&state.name, &state.reservation)?;
    let (dir, _) = state.directory(home, agent, message)?;
    dir.try_lock().map_err(std::io::Error::from)?;
    let file = state.open(&dir, &tmp, OFlags::RDWR)?;
    let before = Stamp::of(&file.metadata()?);
    let surplus = before
        .bytes
        .checked_sub(state.offset)
        .context("direct file was truncated")?;
    ensure!(
        before.bytes <= state.size && surplus <= MAX_RANGE as u64,
        "unexpected direct file length"
    );
    // Our writes only grow the file. A longer file can be an interrupted
    // append. Compare its unacknowledged bytes as they are replayed, keeping
    // the committed prefix digest intact for the final, interruptible scan.
    ensure!(
        before == state.stamp || before.bytes > state.stamp.bytes,
        "partial direct file changed since its last checkpoint"
    );
    let overlap = data.len().min(surplus as usize);
    if overlap > 0 {
        let mut saved = vec![0; overlap];
        file.read_exact_at(&mut saved, state.offset)?;
        ensure!(
            saved == data[..overlap],
            "unacknowledged direct file bytes differ"
        );
    }
    let prefix = state.prefix.extend(&file, state.offset, data)?;
    ensure!(
        before == Stamp::of(&file.metadata()?),
        "direct file changed during verification"
    );
    if overlap < data.len() {
        enough_space(&dir, (data.len() - overlap) as u64)?;
        file.write_all_at(&data[overlap..], before.bytes)?;
    }
    file.sync_all()?;
    let after = Stamp::of(&file.metadata()?);
    let (current, _) = state.directory(home, agent, message)?;
    ensure!(
        after.bytes == end.max(before.bytes)
            && after == Stamp::of(&state.open(&current, &tmp, OFlags::RDONLY)?.metadata()?),
        "direct file changed during write"
    );
    Ok(ReceiverFile {
        offset: end,
        stamp: after,
        prefix,
        ..state.clone()
    })
}

/// This may scan a large file. The short subsequent publish checks exactly the
/// inode and timestamps observed here under the caller's final authorization.
pub(crate) fn verify_receiver_while(
    home: &Path,
    agent: &str,
    message: &str,
    state: &ReceiverFile,
    keep_going: impl FnMut() -> bool,
) -> Result<VerifiedReceiver> {
    ensure!(state.offset == state.size, "direct file is incomplete");
    let tmp = temporary(&state.name, &state.reservation)?;
    let (dir, _) = state.directory(home, agent, message)?;
    dir.try_lock().map_err(std::io::Error::from)?;
    let published = !exists(&dir, &tmp)?;
    let name = if published { &state.name } else { &tmp };
    let file = state.open(&dir, name, OFlags::RDONLY)?;
    let before = Stamp::of(&file.metadata()?);
    ensure!(before.bytes == state.size, "direct file size changed");
    state.prefix.verify(&file, before.bytes, keep_going)?;
    let (current, _) = state.directory(home, agent, message)?;
    ensure!(
        before == Stamp::of(&file.metadata()?)
            && before == Stamp::of(&state.open(&current, name, OFlags::RDONLY)?.metadata()?),
        "direct file changed during final verification"
    );
    Ok(VerifiedReceiver {
        checkpoint: state.clone(),
        stamp: before,
        published,
    })
}

pub(crate) fn finish_receiver(
    home: &Path,
    agent: &str,
    message: &str,
    verified: &VerifiedReceiver,
) -> Result<PathBuf> {
    let state = &verified.checkpoint;
    let tmp = temporary(&state.name, &state.reservation)?;
    let (dir, path) = state
        .directory(home, agent, message)
        .map_err(publication_path_error)?;
    dir.try_lock().map_err(std::io::Error::from)?;
    let name = if verified.published {
        &state.name
    } else {
        if !exists(&dir, &tmp)? {
            let file = state
                .open(&dir, &state.name, OFlags::RDONLY)
                .map_err(publication_path_error)?;
            if verified.stamp.after_rename(&Stamp::of(&file.metadata()?)) {
                bail!(ReverifyReceiver);
            }
            bail!(DestinationChanged(
                "previously published direct file changed"
            ));
        }
        &tmp
    };
    let file = state
        .open(&dir, name, OFlags::RDONLY)
        .map_err(publication_path_error)?;
    ensure!(
        Stamp::of(&file.metadata()?) == verified.stamp,
        DestinationChanged("verified direct file changed")
    );
    if !verified.published {
        renameat_with(&dir, &tmp, &dir, &state.name, RenameFlags::NOREPLACE)
            .map_err(|error| publication_path_error(error.into()))?;
    }
    dir.sync_all()?;
    let (current, _) = state
        .directory(home, agent, message)
        .map_err(publication_path_error)?;
    let published = state
        .open(&current, &state.name, OFlags::RDONLY)
        .map_err(publication_path_error)?;
    let stamp = Stamp::of(&published.metadata()?);
    ensure!(
        verified.stamp.after_rename(&stamp) && stamp == Stamp::of(&file.metadata()?),
        DestinationChanged("published direct file changed")
    );
    Ok(path.join(&state.name))
}

pub(crate) fn cancel_receiver(
    home: &Path,
    agent: &str,
    message: &str,
    state: &ReceiverFile,
) -> Result<()> {
    let tmp = temporary(&state.name, &state.reservation)?;
    let (dir, _) = match state.directory(home, agent, message) {
        Err(error) if missing(&error) => return Ok(()),
        result => result?,
    };
    remove_partial(&dir, &tmp, &state.reservation, Some(state.inode))
}

pub(crate) fn cancel_reservation(
    home: &Path,
    agent: &str,
    message: &str,
    name: &str,
    _size: u64,
    reservation: &str,
) -> Result<()> {
    let tmp = temporary(name, reservation)?;
    let (dir, _) = match slot(home, agent, message, false) {
        Err(error) if missing(&error) => return Ok(()),
        result => result?,
    };
    remove_partial(&dir, &tmp, reservation, None)
}

fn remove_partial(
    dir: &File,
    tmp: &str,
    reservation: &str,
    pinned: Option<Identity>,
) -> Result<()> {
    dir.try_lock().map_err(std::io::Error::from)?;
    let quarantine = recovery(reservation);
    let recovering = exists(dir, &quarantine)?;
    let name = if recovering { &quarantine } else { tmp };
    let file = match marked_file(dir, name, reservation, OFlags::RDONLY) {
        Err(error) if missing(&error) => return Ok(()),
        result => result?,
    };
    let identity = Identity::of(&file)?;
    ensure!(
        pinned.is_none_or(|p| p == identity),
        "partial direct file was replaced"
    );
    if !recovering {
        renameat_with(dir, tmp, dir, &quarantine, RenameFlags::NOREPLACE)?;
    }
    let claimed = marked_file(dir, &quarantine, reservation, OFlags::RDONLY)
        .and_then(|file| Identity::of(&file));
    if claimed.as_ref().ok() != Some(&identity) {
        if !recovering {
            renameat_with(dir, &quarantine, dir, tmp, RenameFlags::NOREPLACE)?;
        }
        anyhow::bail!("partial direct file changed during cleanup");
    }
    unlinkat(dir, &quarantine, AtFlags::empty())?;
    dir.sync_all()?;
    Ok(())
}
