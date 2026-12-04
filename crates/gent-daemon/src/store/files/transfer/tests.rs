use super::*;
use crate::store::files::host::Folders;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
};
use tempfile::{TempDir, tempdir};
use uuid::Uuid;

struct Job {
    home: TempDir,
    agent: String,
    message: String,
    reservation: String,
    import: PathBuf,
    export: PathBuf,
}
impl Job {
    fn new() -> Result<Self> {
        let home = tempdir()?;
        let agent = Uuid::new_v4().to_string();
        let message = Uuid::new_v4().to_string();
        let folders = Folders::open(home.path(), &agent)?;
        Ok(Self {
            home,
            agent,
            export: folders.export_path.join(&message),
            message,
            reservation: Uuid::new_v4().to_string(),
            import: folders.import_path,
        })
    }
    fn create(&self, size: u64) -> Result<ReceiverFile> {
        create_receiver(
            self.home.path(),
            &self.agent,
            &self.message,
            "result",
            size,
            &self.reservation,
        )
    }
    fn append(&self, state: &ReceiverFile, data: &[u8]) -> Result<ReceiverFile> {
        append_range(self.home.path(), &self.agent, &self.message, state, data)
    }
    fn verify(&self, state: &ReceiverFile) -> Result<VerifiedReceiver> {
        verify_receiver_while(self.home.path(), &self.agent, &self.message, state, || true)
    }
    fn finish(&self, verified: &VerifiedReceiver) -> Result<PathBuf> {
        finish_receiver(self.home.path(), &self.agent, &self.message, verified)
    }
    fn cancel(&self, state: &ReceiverFile) -> Result<()> {
        cancel_receiver(self.home.path(), &self.agent, &self.message, state)
    }
    fn temp(&self) -> PathBuf {
        self.export
            .join(format!(".gent-direct-{}.part", self.reservation))
    }
}

#[test]
fn sparse_ranges_above_one_tib() -> Result<()> {
    let job = Job::new()?;
    let boundary = 1u64 << 40;
    let source = File::create(job.import.join("large"))?;
    source.write_all_at(b"before|after", boundary - 6)?;
    let stamp = open_source(job.home.path(), &job.agent, "large")?;
    assert_eq!(stamp.bytes, boundary + 6);
    let read =
        |offset, len| read_source_range(job.home.path(), &job.agent, "large", &stamp, offset, len);
    assert_eq!(read(boundary - 6, 12)?, b"before|after");
    assert_eq!(read(boundary + 1, 5)?, b"after");
    assert!(read(stamp.bytes, 0)?.is_empty());
    assert!(read(u64::MAX, 1).is_err());
    assert!(read(0, MAX_RANGE + 1).is_err());

    // Seed a synthetic, block-aligned checkpoint. Only the last range is real.
    // Bypass the full-capacity acceptance check so this runs on small CI disks.
    let state = job.create(0)?;
    let part = fs::OpenOptions::new().write(true).open(job.temp())?;
    part.set_len(boundary)?;
    part.write_all_at(b"before", boundary - 6)?;
    let mut fixture = serde_json::to_value(&state)?;
    fixture["size"] = (boundary + 6).into();
    fixture["offset"] = boundary.into();
    fixture["stamp"] = serde_json::to_value(Stamp::of(&part.metadata()?))?;
    let checkpoint = job.append(&serde_json::from_value(fixture)?, b"|after")?;
    assert_eq!(checkpoint.offset, boundary + 6);
    let part = File::open(job.temp())?;
    let mut bytes = [0; 12];
    part.read_exact_at(&mut bytes, boundary - 6)?;
    assert_eq!(&bytes, b"before|after");
    assert!(source.metadata()?.blocks() < 4096 && part.metadata()?.blocks() < 4096);
    Ok(())
}

#[test]
fn pinned_source_rejects_edits_substitutions_and_unsafe_paths() -> Result<()> {
    let job = Job::new()?;
    let source = job.import.join("source");
    fs::write(&source, b"original")?;
    let offer = || open_source(job.home.path(), &job.agent, "source");
    let read =
        |stamp: &SourceStamp| read_source_range(job.home.path(), &job.agent, "source", stamp, 0, 1);
    let stamp = offer()?;
    fs::write(&source, b"modified")?;
    assert!(read(&stamp).unwrap_err().is::<SourceChanged>());
    let stamp = offer()?;
    fs::rename(&source, job.import.join("old"))?;
    fs::write(&source, b"modified")?;
    assert!(read(&stamp).unwrap_err().is::<SourceChanged>());
    fs::hard_link(&source, job.import.join("link"))?;
    assert!(offer().is_err());
    fs::remove_file(&source)?;
    symlink(job.import.join("old"), &source)?;
    assert!(offer().is_err());
    assert!(open_source(job.home.path(), &job.agent, "../old").is_err());
    assert!(open_source(job.home.path(), &job.agent, "/old").is_err());
    Ok(())
}

#[test]
fn replay_partial_and_full_writes_then_publish_across_restart() -> Result<()> {
    let job = Job::new()?;
    let n = 180_113;
    let data = (0..n).map(|i| (i % 239) as u8).collect::<Vec<_>>();
    let initial = job.create(n as u64)?;
    assert_eq!(job.create(n as u64)?, initial);
    let old_ino = fs::metadata(job.temp())?.ino();
    let first = job.append(&initial, &data[..80_001])?;
    let first: ReceiverFile = serde_json::from_slice(&serde_json::to_vec(&first)?)?;
    // Simulate ENOSPC partway through the second range, then a smaller replay.
    let part = fs::OpenOptions::new().write(true).open(job.temp())?;
    part.write_all_at(&data[80_001..100_000], 80_001)?;
    part.sync_all()?;
    assert!(job.append(&first, &[0; 100]).is_err());
    let next = job.append(&first, &data[80_001..81_019])?;
    let all = job.append(&next, &data[81_019..])?;
    // Crash after FS success before the checkpoint transaction commits.
    assert_eq!(job.append(&next, &data[81_019..])?, all);
    assert_eq!(all.offset, n as u64);
    assert!(!job.export.join("result").exists());
    let verified = job.verify(&all)?;
    let path = job.finish(&verified)?;
    assert!(job.finish(&verified).unwrap_err().is::<ReverifyReceiver>());
    assert_eq!(path, job.export.join("result"));
    assert!(!job.temp().exists());
    assert_eq!(fs::metadata(&path)?.ino(), old_ino);
    assert_eq!(fs::read(&path)?, data);
    // Crash after rename before marking complete.
    assert_eq!(job.finish(&job.verify(&all)?)?, path);
    job.cancel(&all)?;
    assert_eq!(fs::read(&path)?, data);
    Ok(())
}

#[test]
fn rejects_changed_prefix_truncation_and_edits_after_verification() -> Result<()> {
    let job = Job::new()?;
    let initial = job.create(8)?;
    let first = job.append(&initial, b"abcd")?;
    assert!(job.verify(&first).is_err());
    let part = fs::OpenOptions::new().write(true).open(job.temp())?;
    part.write_all_at(b"x", 0)?;
    assert!(job.append(&first, b"efgh").is_err());
    part.set_len(1)?;
    assert!(job.append(&first, b"efgh").is_err());
    job.cancel(&first)?;
    let all = job.append(&job.create(8)?, b"abcdefgh")?;
    let part = fs::OpenOptions::new().write(true).open(job.temp())?;
    let verified = job.verify(&all)?;
    part.write_all_at(b"z", 7)?;
    assert!(
        job.finish(&verified)
            .unwrap_err()
            .is::<DestinationChanged>()
    );
    assert!(job.verify(&all).is_err());
    assert!(!job.export.join("result").exists());
    Ok(())
}

#[test]
fn preserves_collisions_links_and_replaced_partial_or_directory() -> Result<()> {
    let job = Job::new()?;
    let initial = job.create(0)?;
    let verified = job.verify(&initial)?;
    fs::write(job.export.join("result"), b"someone else's file")?;
    assert!(
        job.finish(&verified)
            .unwrap_err()
            .is::<DestinationChanged>()
    );
    assert_eq!(fs::read(job.export.join("result"))?, b"someone else's file");
    fs::remove_file(job.export.join("result"))?;
    fs::rename(job.temp(), job.export.join("original"))?;
    fs::write(job.temp(), b"user replacement")?;
    assert!(job.cancel(&initial).is_err());
    assert_eq!(fs::read(job.temp())?, b"user replacement");
    fs::remove_file(job.temp())?;
    symlink(job.export.join("original"), job.temp())?;
    assert!(job.finish(&verified).is_err());
    assert!(job.cancel(&initial).is_err());
    fs::remove_file(job.temp())?;
    fs::rename(job.export.join("original"), job.temp())?;
    fs::hard_link(job.temp(), job.export.join("link"))?;
    assert!(job.verify(&initial).is_err());
    fs::remove_file(job.export.join("link"))?;
    let moved = job.export.with_extension("moved");
    fs::rename(&job.export, &moved)?;
    fs::create_dir(&job.export)?;
    fs::set_permissions(&job.export, fs::Permissions::from_mode(0o700))?;
    assert!(job.verify(&initial).is_err());
    assert!(job.cancel(&initial).is_err());
    assert!(!job.export.join("result").exists());
    Ok(())
}

#[test]
fn empty_files_space_checks_and_cleanup_with_uncommitted_progress() -> Result<()> {
    let job = Job::new()?;
    assert!(job.create(u64::MAX).is_err());
    assert!(!job.temp().exists());
    let initial = job.create(4)?;
    let _lost = job.append(&initial, b"data")?;
    let recovered = job.create(4)?;
    assert_eq!(job.append(&recovered, b"data")?.offset, 4);
    let cancel = || {
        cancel_reservation(
            job.home.path(),
            &job.agent,
            &job.message,
            "result",
            4,
            &job.reservation,
        )
    };
    cancel()?;
    cancel()?;
    assert!(!job.temp().exists());
    let empty = job.create(0)?;
    let path = job.finish(&job.verify(&empty)?)?;
    assert_eq!(fs::metadata(&path)?.len(), 0);
    let recovered = job.create(0)?;
    assert_eq!(job.finish(&job.verify(&recovered)?)?, path);
    Ok(())
}

#[test]
fn interrupted_verification_releases_file_for_cleanup() -> Result<()> {
    let job = Job::new()?;
    let data = vec![37; 8 * 1024 * 1024 + 1];
    let state = job.append(&job.create(data.len() as u64)?, &data)?;
    let mut polls = 0;
    let verified = verify_receiver_while(job.home.path(), &job.agent, &job.message, &state, || {
        polls += 1;
        polls == 1
    });
    assert!(verified.is_err());
    assert_eq!(polls, 2);
    job.cancel(&state)?;
    assert!(!job.temp().exists());
    Ok(())
}

#[test]
fn replay_preserves_prior_commitment_when_prefix_was_edited() -> Result<()> {
    let job = Job::new()?;
    let prefix = vec![9; 128 * 1024];
    let initial = job.create(prefix.len() as u64 + 4)?;
    let first = job.append(&initial, &prefix)?;
    let part = fs::OpenOptions::new().write(true).open(job.temp())?;
    part.write_all_at(b"x", 0)?;
    part.write_all_at(b"tai", first.offset)?;
    let replayed = job.append(&first, b"tail")?;
    assert!(job.verify(&replayed).is_err());
    assert!(!job.export.join("result").exists());
    Ok(())
}

#[test]
fn cleanup_recovers_claimed_partial_and_preserves_new_occupant() -> Result<()> {
    let job = Job::new()?;
    let state = job.create(5)?;
    let quarantine = job
        .export
        .join(format!(".gent-direct-{}.remove", job.reservation));
    fs::rename(job.temp(), &quarantine)?;
    fs::write(job.temp(), b"leave this file alone")?;
    job.cancel(&state)?;
    assert!(!quarantine.exists());
    assert_eq!(fs::read(job.temp())?, b"leave this file alone");
    Ok(())
}

#[test]
fn lock_contention_returns_retryable_io_error() -> Result<()> {
    let job = Job::new()?;
    let state = job.create(1)?;
    let directory = File::open(&job.export)?;
    directory.try_lock()?;
    let error = job.append(&state, b"x").unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().map(|e| e.kind()),
        Some(std::io::ErrorKind::WouldBlock)
    );
    drop(directory);
    assert_eq!(job.append(&state, b"x")?.offset, 1);
    Ok(())
}
