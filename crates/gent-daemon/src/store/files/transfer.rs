//! Directory-relative native handoff I/O. The caller authenticates the agent,
//! authorizes the job and runs range I/O outside the Store transaction.
use super::host::{Stamp, agent_directory, basename, existing_directory, owned_regular};
use anyhow::{Context, Result, ensure};
use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    fs::File,
    os::unix::fs::{FileExt, MetadataExt},
    path::Path,
};

mod commitment;
mod receiver;
pub(crate) use receiver::{
    ReceiverFile, VerifiedReceiver, append_range, cancel_receiver, cancel_reservation,
    create_receiver, finish_receiver, verify_receiver_while,
};

#[cfg(test)]
mod tests;

pub(crate) const MAX_RANGE: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    device: u64,
    inode: u64,
}

impl Identity {
    fn of(file: &File) -> Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SourceStamp {
    pub bytes: u64,
    directory: Identity,
    file: Stamp,
}

#[derive(Debug)]
pub(crate) struct SourceChanged;

impl fmt::Display for SourceChanged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("offered source file changed or is unavailable")
    }
}

impl std::error::Error for SourceChanged {}

/// Publication found a foreign or modified destination. Retrying this witness
/// cannot authorize replacement.
#[derive(Debug)]
pub(crate) struct DestinationChanged(&'static str);

impl std::fmt::Display for DestinationChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for DestinationChanged {}

/// A rename reached the filesystem before its Store transaction committed.
/// Drop the pre-rename witness and verify the published inode outside the lock.
#[derive(Debug)]
pub(crate) struct ReverifyReceiver;
impl std::fmt::Display for ReverifyReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("direct file was published before its receipt; reverify destination")
    }
}
impl std::error::Error for ReverifyReceiver {}

fn source(home: &Path, agent: &str, name: &str) -> Result<(File, SourceStamp)> {
    basename(name)?;
    let agent_dir = agent_directory(home, agent, existing_directory)?;
    let import = existing_directory(&agent_dir, "outbox")?;
    let file = owned_regular(&import, name, OFlags::RDONLY)?;
    let stamp = Stamp::of(&file.metadata()?);
    Ok((
        file,
        SourceStamp {
            bytes: stamp.bytes,
            directory: Identity::of(&import)?,
            file: stamp,
        },
    ))
}

pub(crate) fn open_source(home: &Path, agent: &str, name: &str) -> Result<SourceStamp> {
    Ok(source(home, agent, name)?.1)
}

/// A zero-length read at EOF performs the final source identity check.
pub(crate) fn read_source_range(
    home: &Path,
    agent: &str,
    name: &str,
    pinned: &SourceStamp,
    offset: u64,
    len: usize,
) -> Result<Vec<u8>> {
    range_end(offset, len, pinned.bytes)?;
    let read = || -> Result<Vec<u8>> {
        let (file, current) = source(home, agent, name)?;
        ensure!(&current == pinned, "import identity changed");
        let mut data = vec![0; len];
        file.read_exact_at(&mut data, offset)?;
        ensure!(
            Stamp::of(&file.metadata()?) == pinned.file && &source(home, agent, name)?.1 == pinned,
            "import changed while reading"
        );
        Ok(data)
    };
    read().context(SourceChanged)
}

fn range_end(offset: u64, len: usize, total: u64) -> Result<u64> {
    ensure!(len <= MAX_RANGE, "direct file range too large");
    let end = offset
        .checked_add(len as u64)
        .context("range offset overflow")?;
    ensure!(end <= total, "direct file range exceeds offered size");
    Ok(end)
}
