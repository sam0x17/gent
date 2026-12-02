//! Cargo holds a second lease across exec so cleanup can detect a build whose
//! updater died before Cargo acquired (or after it released) its target locks.
use anyhow::Result;
use std::{
    fs::{self, File},
    io::ErrorKind,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
};

const PREFIX: &str = "stage-";
const MARKER: &str = ".gent-stage-v1";
pub(super) const CARGO_LEASE: &str = "cargo-stage.lock";

pub(super) struct Stage {
    pub path: PathBuf,
    lease: File,
}

impl Stage {
    pub fn create(directory: &Path) -> Result<Self> {
        let lease = gent_daemon::config::state_lock(directory, CARGO_LEASE)?;
        let temporary = tempfile::Builder::new()
            .prefix(PREFIX)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(directory)?;
        File::create_new(temporary.path().join(MARKER))?;
        Ok(Self {
            path: temporary.keep(),
            lease,
        })
    }

    // An empty regular file supplies EOF like /dev/null. The descriptor holds
    // the flock until Cargo exits, including when the updater is killed.
    pub fn cargo_stdin(&self) -> Result<Stdio> {
        Ok(self.lease.try_clone()?.into())
    }
}

// The caller holds both leases. Older unmarked stages have ambiguous ownership.
pub(super) fn owned(entry: &fs::DirEntry) -> Result<bool> {
    let name = entry.file_name();
    let Some(suffix) = name.to_str().and_then(|n| n.strip_prefix(PREFIX)) else {
        return Ok(false);
    };
    if suffix.len() != 6 || !suffix.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(false);
    }
    let dir = entry.metadata()?;
    if !dir.is_dir() || dir.uid() != rustix::process::geteuid().as_raw() || dir.mode() & 0o077 != 0
    {
        return Ok(false);
    }
    match fs::symlink_metadata(entry.path().join(MARKER)) {
        Ok(meta) => {
            Ok(meta.is_file() && meta.uid() == dir.uid() && meta.nlink() == 1 && meta.len() == 0)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
