//! A framed, streaming tree. Only ordinary files, directories and opaque
//! symlinks are copied. Never extract through links or merge existing trees.
use super::{read, write};
use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, Mode, OFlags, RenameFlags, open, renameat_with};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File, Metadata, Permissions},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt, symlink},
    },
    path::{Component, Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
enum Entry {
    File(Vec<u8>, u32, u64),
    Directory(Vec<u8>, u32),
    Link(Vec<u8>, Vec<u8>),
    End,
}

pub(super) struct Tree {
    root: PathBuf,
    entries: Vec<(PathBuf, Metadata)>,
    pub bytes: u64,
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.mode() == b.mode()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}

impl Tree {
    pub fn scan(root: &Path, private: &[PathBuf]) -> Result<Self> {
        let root = root
            .canonicalize()
            .context("source directory is unavailable")?;
        ensure!(
            root.parent().is_some() && root.is_dir(),
            "choose a project directory"
        );
        for path in private {
            if let Ok(path) = path.canonicalize() {
                ensure!(
                    !path.starts_with(&root) && !root.starts_with(&path),
                    "the project must be separate from Gent and Quip state"
                );
            }
        }
        ensure!(
            !root
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|m| !m.is_dir()),
            "linked Git worktree detected; use a standalone checkout"
        );
        let mut tree = Self {
            root,
            entries: vec![],
            bytes: 0,
        };
        tree.discover(Path::new(""))?;
        Ok(tree)
    }
    fn discover(&mut self, rel: &Path) -> Result<()> {
        let path = self.root.join(rel);
        let meta = path.symlink_metadata()?;
        let dir = meta.is_dir();
        ensure!(
            dir || meta.is_file() || meta.is_symlink(),
            "source contains a socket, device or FIFO; stop the application and remove the special file first"
        );
        if meta.is_file() {
            self.bytes = self
                .bytes
                .checked_add(meta.len())
                .context("project too large")?;
        }
        self.entries.push((rel.to_path_buf(), meta));
        if dir {
            for child in fs::read_dir(&path)? {
                self.discover(&rel.join(child?.file_name()))?;
            }
        }
        Ok(())
    }
    pub fn verify(&self) -> Result<()> {
        for (rel, meta) in &self.entries {
            ensure!(
                same(meta, &self.root.join(rel).symlink_metadata()?),
                "source tree changed during transfer"
            );
        }
        Ok(())
    }
    pub fn send(&self, output: &mut impl Write, mut progress: impl FnMut(u64)) -> Result<()> {
        let mut done = 0;
        for (rel, meta) in &self.entries {
            let path = self.root.join(rel);
            ensure!(
                same(meta, &path.symlink_metadata()?),
                "source changed during copy"
            );
            let name = rel.as_os_str().as_bytes().to_vec();
            let mode = meta.mode() & 0o777;
            if meta.is_file() {
                let file = File::from(open(
                    &path,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
                    Mode::empty(),
                )?);
                ensure!(same(meta, &file.metadata()?), "source changed during open");
                write(output, &Entry::File(name, mode, meta.len()))?;
                let digest = stream(file, &mut *output, meta.len(), |n| progress(done + n))?;
                output.write_all(&digest)?;
                done += meta.len();
            } else if meta.is_dir() {
                if !name.is_empty() {
                    write(output, &Entry::Directory(name, mode))?;
                }
            } else {
                write(
                    output,
                    &Entry::Link(name, fs::read_link(path)?.as_os_str().as_bytes().to_vec()),
                )?;
            }
        }
        write(output, &Entry::End)?;
        output.flush()?;
        Ok(())
    }
}

fn stream(
    mut input: impl Read,
    mut output: impl Write,
    len: u64,
    mut progress: impl FnMut(u64),
) -> Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    let mut done = 0;
    while done < len {
        let chunk = &mut buf[..(len - done).min(65536) as usize];
        input.read_exact(chunk)?;
        hash.update(&*chunk);
        output.write_all(chunk)?;
        done += chunk.len() as u64;
        progress(done);
    }
    Ok(hash.finalize().into())
}

fn child(root: &Path, name: &[u8]) -> Result<PathBuf> {
    let path = Path::new(OsStr::from_bytes(name));
    ensure!(
        !name.is_empty() && path.components().all(|c| matches!(c, Component::Normal(_))),
        "invalid migration path"
    );
    Ok(root.join(path))
}

pub(super) fn receive(input: &mut impl Read, root: &Path, bytes: u64) -> Result<()> {
    let mut modes = vec![];
    let mut links = vec![];
    let mut left = bytes;
    loop {
        match read(input)? {
            Entry::File(name, mode, len) => {
                left = left.checked_sub(len).context("unexpected file size")?;
                let file = File::create_new(child(root, &name)?)?;
                let digest = stream(&mut *input, &file, len, |_| {})?;
                let mut expected = [0; 32];
                input.read_exact(&mut expected)?;
                ensure!(digest == expected, "file verification failed");
                file.set_permissions(Permissions::from_mode(mode & 0o777))?;
                file.sync_all()?;
            }
            Entry::Directory(name, mode) => {
                let path = child(root, &name)?;
                fs::create_dir(&path)?;
                modes.push((path, mode));
            }
            Entry::Link(name, target) => links.push((child(root, &name)?, target)),
            Entry::End => break,
        }
    }
    ensure!(left == 0, "incomplete directory transfer");
    // Defer all links until no further paths can be written through them.
    for (path, target) in links {
        symlink(OsStr::from_bytes(&target), path)?;
    }
    for (path, mode) in modes.into_iter().rev() {
        fs::set_permissions(path, Permissions::from_mode(mode & 0o777))?;
    }
    Ok(())
}

pub(super) fn publish(stage: &Path, destination: &Path) -> Result<()> {
    renameat_with(CWD, stage, CWD, destination, RenameFlags::NOREPLACE)
        .context("could not install directory without replacing an existing path")?;
    File::open(destination.parent().context("destination needs a parent")?)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn round_trip_checks_bytes_modes_and_source_changes() -> Result<()> {
        let src = tempdir()?;
        let dest = tempdir()?;
        let file = src.path().join(".tool");
        fs::write(&file, vec![42; 100_000])?;
        fs::set_permissions(&file, Permissions::from_mode(0o751))?;
        fs::create_dir(src.path().join("empty"))?;
        symlink(".tool", src.path().join("link"))?;
        let tree = Tree::scan(src.path(), &[])?;
        let mut buffer = Vec::new();
        let mut copied = 0;
        tree.send(&mut buffer, |n| copied = n)?;
        assert_eq!(copied, 100_000);
        receive(&mut buffer.as_slice(), dest.path(), tree.bytes)?;
        assert_eq!(fs::read(dest.path().join("link"))?, fs::read(&file)?);
        assert_eq!(
            fs::metadata(dest.path().join(".tool"))?.mode() & 0o777,
            0o751
        );
        assert!(dest.path().join("empty").is_dir());
        tree.verify()?;
        fs::write(&file, "changed")?;
        assert!(tree.verify().is_err());
        assert!(tree.send(&mut Vec::new(), |_| {}).is_err());
        Ok(())
    }

    #[test]
    fn receiving_rejects_corruption_traversal_and_writes_through_links() -> Result<()> {
        let outer = tempdir()?;
        let root = outer.path().join("stage");
        fs::create_dir(&root)?;
        for name in [
            b"../outside".as_slice(),
            b"/absolute",
            b"sub/../file",
            b".",
            b"",
        ] {
            assert!(child(&root, name).is_err());
        }
        let mut bytes = Vec::new();
        write(&mut bytes, &Entry::Link(b"link".to_vec(), b"..".to_vec()))?;
        write(
            &mut bytes,
            &Entry::Directory(b"link/outside".to_vec(), 0o700),
        )?;
        write(&mut bytes, &Entry::End)?;
        assert!(receive(&mut bytes.as_slice(), &root, 0).is_err());
        assert!(!outer.path().join("outside").exists());
        bytes.clear();
        write(&mut bytes, &Entry::File(b"file".to_vec(), 0o600, 1))?;
        bytes.extend_from_slice(&[0; 33]);
        write(&mut bytes, &Entry::End)?;
        assert!(receive(&mut bytes.as_slice(), &root, 1).is_err());
        Ok(())
    }

    #[test]
    fn no_replace_holds_even_if_a_destination_appears_after_preflight() -> Result<()> {
        let root = tempdir()?;
        let stage = root.path().join("stage");
        let destination = root.path().join("destination");
        fs::create_dir(&stage)?;
        fs::create_dir(&destination)?;
        assert!(publish(&stage, &destination).is_err());
        fs::remove_dir(&destination)?;
        symlink("nowhere", &destination)?;
        assert!(publish(&stage, &destination).is_err());
        assert!(destination.is_symlink() && stage.is_dir());
        assert!(Tree::scan(root.path(), std::slice::from_ref(&stage)).is_err());
        fs::write(stage.join(".git"), "gitdir: ../other")?;
        assert!(Tree::scan(&stage, &[]).is_err());
        Ok(())
    }
}
