//! Budget complete updater-owned target directories under the install lock.
use super::{
    cache::SHARED,
    install::{Installation, UpdateLock},
    mounts::Mounts,
    staging,
};
use anyhow::{Context, Result, ensure};
use gent_daemon::config;
use std::{
    cmp::Reverse, collections::HashSet, fs, io::ErrorKind, os::unix::fs::MetadataExt, path::Path,
};

pub(super) async fn enforce(
    home: &Path,
    installation: &Installation,
    lock: UpdateLock,
    built_revisions: Option<[String; 2]>,
) {
    let installation = installation.clone();
    let home = home.to_owned();
    // Cancellation of the async caller must not release the install lock while
    // the filesystem worker is walking or removing a cache.
    let result = tokio::task::spawn_blocking(move || {
        clean_and_report(Some(&home), &installation, lock, built_revisions.as_ref())
    })
    .await;
    if let Err(error) = result
        .map_err(anyhow::Error::from)
        .and_then(|result| result)
    {
        eprintln!("Gent update cache cleanup pending: {error}");
    }
}

pub(super) fn clear(installation: &Installation) -> Result<serde_json::Value> {
    let retained = clean_and_report(None, installation, installation.lock()?, None)?;
    Ok(serde_json::json!({"state":"cleaned","retained_target_bytes":retained}))
}

fn clean_and_report(
    home: Option<&Path>,
    installation: &Installation,
    _lock: UpdateLock,
    built_revisions: Option<&[String; 2]>,
) -> Result<u64> {
    let result = clean(home, &installation.directory, built_revisions);
    let report = serde_json::json!({
        "finished_at": super::now(),
        "retained_target_bytes": result.as_ref().ok(),
        "error": result.as_ref().err().map(ToString::to_string),
    });
    installation.write("cache-cleanup.json", &report)?;
    result
}

fn clean(
    home: Option<&Path>,
    directory: &Path,
    built_revisions: Option<&[String; 2]>,
) -> Result<u64> {
    let mounts = Mounts::read(directory)?;
    let device = fs::symlink_metadata(directory)?.dev();
    let _lease = config::state_lock(directory, staging::CARGO_LEASE)
        .context("cannot acquire the Cargo staging lease for cleanup")?;
    let mut stage_error = None;
    for entry in fs::read_dir(directory)? {
        let remove = || -> Result<()> {
            let entry = entry?;
            let path = entry.path();
            if !mounts.intersects(&path) && staging::owned(&entry)? {
                allocation(&path, device, &HashSet::new())?;
                fs::remove_dir_all(path)?;
            }
            Ok(())
        };
        if let Err(error) = remove() {
            stage_error = Some(error.context("could not clear abandoned update staging"));
        }
    }
    let budget = match home {
        None => 0,
        Some(home) if config::path(home).try_exists()? => config::load(home)
            .context("cannot read the node-local update cache budget")?
            .update_cache_bytes()?,
        Some(_) => config::DEFAULT_UPDATE_CACHE_BYTES,
    };
    let retained = prune(directory, &mounts, device, budget, built_revisions)?;
    stage_error.map_or(Ok(retained), Err)
}

// All paths are inside the private installation under its writer lock. Count
// allocated 512-byte blocks including directories and links, like Unix du.
// Never descend through a symlink or delete a tree spanning devices.
fn allocation(
    root: &Path,
    device: u64,
    retained_links: &HashSet<u64>,
) -> Result<(u64, HashSet<u64>)> {
    let mut paths = vec![root.to_owned()];
    let mut bytes = 0u64;
    let mut links = HashSet::new();
    while let Some(path) = paths.pop() {
        let meta = fs::symlink_metadata(&path)?;
        ensure!(
            meta.dev() == device,
            "update artifact crosses a filesystem boundary"
        );
        if meta.is_dir() {
            for entry in fs::read_dir(path)? {
                paths.push(entry?.path());
            }
        } else if meta.nlink() > 1
            && (retained_links.contains(&meta.ino()) || !links.insert(meta.ino()))
        {
            continue;
        }
        bytes = bytes.saturating_add(meta.blocks().saturating_mul(512));
    }
    Ok((bytes, links))
}

fn prune(
    directory: &Path,
    mounts: &Mounts,
    device: u64,
    budget: u64,
    built_revisions: Option<&[String; 2]>,
) -> Result<u64> {
    let target = directory.join("target");
    if mounts.covers(&target) {
        return Ok(0);
    }
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.is_dir() && meta.dev() == device => {}
        Ok(_) => return Ok(0),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    }
    let mut caches = Vec::new();
    for entry in fs::read_dir(target)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name != SHARED && !crate::build_info::valid_commit(name) {
            continue;
        }
        if mounts.intersects(&entry.path()) {
            continue;
        }
        let meta = entry.metadata()?;
        if meta.is_dir()
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.dev() == device
        {
            let obsolete = name != SHARED
                && built_revisions.is_some_and(|keep| !keep.iter().any(|sha| sha == name));
            caches.push((
                name != SHARED,
                Reverse((meta.mtime(), meta.mtime_nsec())),
                entry.path(),
                obsolete,
            ));
        }
    }
    caches.sort_unstable();
    let mut retained_links = HashSet::new();
    let mut remaining = budget;
    for (_, _, path, obsolete) in caches {
        let (bytes, links) = allocation(&path, device, &retained_links)?;
        if !obsolete && budget != 0 && bytes <= remaining {
            remaining -= bytes;
            retained_links.extend(links);
        } else {
            fs::remove_dir_all(path)?;
        }
    }
    Ok(budget - remaining)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn exact_budget_deduplicates_links_and_charges_sparse_files_by_blocks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mounts = Mounts::read(root).unwrap();
        let device = root.metadata().unwrap().dev();
        let shared = root.join("target/shared");
        let old = root.join("target").join("a".repeat(40));
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir(&old).unwrap();
        let file = shared.join("dependency");
        fs::write(&file, vec![7u8; 16384]).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_len(1 << 30)
            .unwrap();
        fs::hard_link(&file, old.join("linked")).unwrap();
        fs::hard_link(&file, shared.join("linked")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("keep"), b"untouched").unwrap();
        let link = shared.join("outside");
        symlink(outside.path(), &link).unwrap();
        let size = |path: &Path| fs::symlink_metadata(path).unwrap().blocks() * 512;
        let shared_bytes = size(&shared) + size(&file) + size(&link);
        let budget = shared_bytes + size(&old);
        assert_eq!(prune(root, &mounts, device, budget, None).unwrap(), budget);
        assert!(shared.exists() && old.exists());
        // Give the legacy tree some exclusive blocks even on filesystems with
        // zero allocated bytes for an empty directory.
        fs::write(old.join("extra"), vec![0x55u8; 8192]).unwrap();
        assert_eq!(
            prune(root, &mounts, device, shared_bytes, None).unwrap(),
            shared_bytes
        );
        assert!(shared.exists() && !old.exists());
        assert_eq!(prune(root, &mounts, device, 1, None).unwrap(), 0);
        assert!(!shared.exists());
        assert_eq!(fs::read(outside.path().join("keep")).unwrap(), b"untouched");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn zero_budget_skips_a_mounted_tree_and_prunes_unaffected_siblings() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        let shared = target.join(SHARED);
        let legacy = target.join("a".repeat(40));
        let mount = shared.join("release");
        fs::create_dir_all(&mount).unwrap();
        fs::create_dir(&legacy).unwrap();
        let info = format!(
            "35 28 8:1 /unrelated {} rw - ext4 /dev/disk rw\n",
            mount.canonicalize().unwrap().display()
        );
        let mounts = Mounts::from_mountinfo(root.path(), info.as_bytes()).unwrap();
        let device = root.path().metadata().unwrap().dev();
        assert_eq!(prune(root.path(), &mounts, device, 0, None).unwrap(), 0);
        assert!(mount.is_dir());
        assert!(!legacy.exists());
    }

    #[test]
    fn verified_build_discards_obsolete_revisions_even_below_budget() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        let keep = ["a".repeat(40), "b".repeat(40)];
        let obsolete = "c".repeat(40);
        for name in [SHARED, &keep[0], &keep[1], &obsolete, "release"] {
            fs::create_dir(target.join(name)).unwrap();
        }
        prune(
            root.path(),
            &Mounts::read(root.path()).unwrap(),
            root.path().metadata().unwrap().dev(),
            u64::MAX,
            Some(&keep),
        )
        .unwrap();
        assert!(!target.join(obsolete).exists());
        for name in [SHARED, &keep[0], &keep[1], "release"] {
            assert!(target.join(name).is_dir());
        }
    }
}
