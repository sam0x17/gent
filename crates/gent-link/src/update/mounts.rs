//! Mounts inside the installation are external even when a bind mount has the
//! same device number as its parent.
use anyhow::Result;
use std::path::{Path, PathBuf};

pub(super) struct Mounts(Vec<PathBuf>);

impl Mounts {
    pub fn read(directory: &Path) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let info = std::fs::read("/proc/self/mountinfo")?;
            Self::from_mountinfo(directory, &info)
        }
        #[cfg(not(target_os = "linux"))]
        {
            // The artifact walk additionally checks st_dev before descent.
            let _ = directory;
            Ok(Self(Vec::new()))
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn from_mountinfo(directory: &Path, info: &[u8]) -> Result<Self> {
        use anyhow::Context;
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let root = directory.canonicalize()?;
        let mut mounts = Vec::new();
        for line in info.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let field = line
                .split(|b| *b == b' ')
                .nth(4)
                .context("invalid mountinfo")?;
            let mut path = Vec::new();
            let mut chars = field.iter().copied();
            while let Some(byte) = chars.next() {
                path.push(if byte == b'\\' {
                    match [chars.next(), chars.next(), chars.next()] {
                        [Some(b'0'), Some(b'4'), Some(b'0')] => b' ',
                        [Some(b'0'), Some(b'1'), Some(b'1')] => b'\t',
                        [Some(b'0'), Some(b'1'), Some(b'2')] => b'\n',
                        [Some(b'1'), Some(b'3'), Some(b'4')] => b'\\',
                        _ => anyhow::bail!("unknown mountinfo escape"),
                    }
                } else {
                    byte
                });
            }
            if let Ok(relative) = Path::new(OsStr::from_bytes(&path)).strip_prefix(&root) {
                mounts.push(directory.join(relative));
            }
        }
        Ok(Self(mounts))
    }

    pub fn covers(&self, path: &Path) -> bool {
        self.0.iter().any(|mount| path.starts_with(mount))
    }

    pub fn intersects(&self, tree: &Path) -> bool {
        self.covers(tree) || self.0.iter().any(|mount| mount.starts_with(tree))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn bind_mounts_at_above_and_inside_artifacts_use_path_components() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let info = format!(
            "35 28 8:1 /somewhere {} rw - ext4 /dev/disk rw\n",
            path.join(r"target/shared/a\040b").display()
        );
        let mounts = Mounts::from_mountinfo(root.path(), info.as_bytes()).unwrap();
        for name in [
            "target/shared",
            "target/shared/a b",
            "target/shared/a b/deps",
        ] {
            assert!(mounts.intersects(&root.path().join(name)));
        }
        assert!(!mounts.intersects(&root.path().join("target/shared2")));
        assert!(!mounts.covers(&root.path().join("target")));
    }
}
