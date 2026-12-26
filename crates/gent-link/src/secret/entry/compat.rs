//! A running v1 MCP process can predate Desktop publication. Supervise one
//! current helper for pending requests. Only the helper reads the private
//! records and keys. Neither chat text nor host hook payloads create requests.
use super::*;
use std::process::Stdio;

fn modified(dir: &Path) -> Option<SystemTime> {
    let meta = fs::symlink_metadata(dir).ok()?;
    (meta.is_dir() && managed_file::owned_not_world_writable(&meta))
        .then(|| meta.modified().ok())?
}

// Atomic request writes change the directory timestamp. A quiet profile
// costs one stat per tick and never creates a requests directory.
pub(crate) async fn maintain(home: &Path) {
    let dir = home.join("secret-requests");
    let mut previous = None;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let stamp = modified(&dir);
        if stamp.is_none() || previous == stamp {
            continue;
        }
        previous = stamp;
        let Ok(exe) = super::super::prompt_executable() else {
            continue;
        };
        let status = tokio::process::Command::new(exe)
            .arg("--home")
            .arg(home)
            .args(["secret", "mirror-pending"])
            .env("TOKIO_WORKER_THREADS", "2")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status()
            .await;
        if !status.is_ok_and(|s| s.success()) {
            tokio::time::sleep(Duration::from_secs(5)).await;
            previous = None;
        }
    }
}

fn candidates(dir: &Path) -> Result<Vec<Record>> {
    let time = now()?;
    let mut pending = Vec::new();
    for entry in fs::read_dir(dir)?.take(4096) {
        let Ok(name) = entry?.file_name().into_string() else {
            continue;
        };
        if !issued(&name).is_ok_and(|start| start <= time + 60 && start + LIFETIME > time)
            || dir.join(format!("{name}.prompt")).try_exists()?
        {
            continue;
        }
        if let Ok(r) = Record::load(dir, &name)
            && r.current(time) == State::Pending
            && !r.terminal_open
            && r.message_id.is_none()
        {
            pending.push(r);
        }
    }
    Ok(pending)
}

pub(crate) async fn mirror(home: &Path) -> Result<()> {
    let dir = home.join("secret-requests");
    ensure!(modified(&dir).is_some(), "request directory unavailable");
    config::private_dir(&dir)?;
    let mut tasks = tokio::task::JoinSet::new();
    let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    let mut started = std::collections::HashSet::new();
    let mut previous = None;
    loop {
        let stamp = modified(&dir);
        if stamp != previous {
            previous = stamp;
            for record in candidates(&dir)? {
                if !started.insert(record.request_id.clone()) {
                    continue;
                }
                let (home, dir, limit) = (home.to_owned(), dir.clone(), limit.clone());
                tasks.spawn(async move {
                    let permit = limit.acquire().await?;
                    let record = Record::load(&dir, &record.request_id)?;
                    ensure!(
                        record.current(now()?) == State::Pending
                            && !record.terminal_open
                            && record.message_id.is_none()
                            && !dir
                                .join(format!("{}.prompt", record.request_id))
                                .try_exists()?,
                        "private request changed"
                    );
                    verify_target(&home, &record).await?;
                    let path = home.join("secret-entry-keys").join(&record.request_id);
                    let ready = desktop::publish(&home, &record, !path.try_exists()?, None).await?;
                    drop(permit);
                    desktop::collect(&home, &dir, ready).await
                });
            }
        }
        if tasks.is_empty() {
            return Ok(());
        }
        tokio::select! {
            _ = tasks.join_next() => {},
            _ = tokio::time::sleep(Duration::from_secs(1)) => {},
        }
    }
}
