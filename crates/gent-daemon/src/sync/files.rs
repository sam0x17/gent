//! Bounded file transfers run independently of the chat scheduler.
use super::*;
use crate::{file_transport::FileRelay, store::FileJob};

pub(super) struct Scheduler {
    relay: FileRelay,
    retries: BTreeMap<String, Retry>,
    cursor: usize,
}
pub(super) struct Worker(JoinHandle<()>);
impl Drop for Worker {
    fn drop(&mut self) {
        self.0.abort();
    }
}
impl Scheduler {
    pub fn start(mut self, store: SharedStore, direct: Option<Arc<direct::Direct>>) -> Worker {
        let wakeup = store
            .lock()
            .expect("store lock poisoned")
            .attachment_wakeup
            .clone();
        Worker(tokio::spawn(async move {
            loop {
                // Attachment commits have their own signal. Keep the periodic
                // check for existing files that become eligible later.
                let progressed = self
                    .tick(store.clone(), direct.as_ref())
                    .await
                    .unwrap_or(false);
                let mut pause = if progressed {
                    Duration::from_millis(10)
                } else {
                    Duration::from_secs(1)
                };
                if let Some(delay) = self.delay() {
                    pause = pause.min(delay);
                }
                tokio::select! {
                    () = wakeup.notified() => {}
                    () = tokio::time::sleep(pause) => {}
                }
            }
        }))
    }

    pub fn new(relay: FileRelay) -> Self {
        Self {
            relay,
            retries: BTreeMap::new(),
            cursor: 0,
        }
    }
    pub fn delay(&self) -> Option<Duration> {
        self.retries
            .values()
            .map(|r| r.at.saturating_duration_since(Instant::now()))
            .min()
    }
    pub async fn tick(
        &mut self,
        store: SharedStore,
        direct: Option<&Arc<direct::Direct>>,
    ) -> Result<bool> {
        let jobs = local(store.clone(), |s| s.file_jobs()).await?;
        self.retries.retain(|id, _| jobs.contains(id));
        let begin = self.cursor.min(jobs.len());
        let end = (begin + 16).min(jobs.len());
        let selected: Vec<_> = jobs[begin..end]
            .iter()
            .filter(|id| self.retries.get(*id).is_none_or(|r| r.at <= Instant::now()))
            .cloned()
            .collect();
        self.cursor = if end == jobs.len() { 0 } else { end };
        let mut progressed = self.cursor != 0;
        let mut work = stream::iter(selected)
            .map(|id| {
                let store = store.clone();
                let relay = self.relay.clone();
                async move {
                    let result = transfer_file(store, relay, direct, &id).await;
                    (id, result)
                }
            })
            .buffer_unordered(4);
        while let Some((id, result)) = work.next().await {
            let delay = match result {
                Ok(true) => {
                    progressed = true;
                    self.retries.remove(&id);
                    continue;
                }
                Ok(false) => Duration::from_secs(30),
                Err(_) => self.retries.get(&id).map_or(Duration::from_secs(1), |r| {
                    (r.delay * 2).min(Duration::from_secs(30))
                }),
            };
            // No IDs, metadata, paths, keys, or value-bearing transport errors in logs.
            self.retries.insert(
                id,
                Retry {
                    at: Instant::now() + delay,
                    delay,
                },
            );
        }
        Ok(progressed)
    }
}
async fn transfer_file(
    store: SharedStore,
    relay: FileRelay,
    direct: Option<&Arc<direct::Direct>>,
    id: &str,
) -> Result<bool> {
    let object = id.to_owned();
    let Some(job) = local(store.clone(), move |s| s.file_transfer(&object)).await? else {
        return Ok(false);
    };
    let participants = job.participants.clone();
    let scope = local(store.clone(), move |s| s.transport_scope(&participants)).await?;
    let relay = relay.with_scope(scope);
    if job.kind == FileJob::ConfirmStorage {
        let snapshot = relay
            .status(id)
            .await?
            .context("attachment storage unavailable")?;
        return local(store, move |s| s.confirm_file_storage(&job.id, &snapshot)).await;
    }
    if matches!(job.kind, FileJob::Upload | FileJob::PublishLocal) {
        let mut snapshot = relay.reserve(id, &job.manifest).await?;
        // One reservation reports all chunks the relay has. A lost PUT reply
        // is reconciled on the next reservation using the original ciphertext.
        let missing: Vec<_> = (0..job.manifest.chunks.len() as u32)
            .filter(|i| !snapshot.uploaded.contains(i))
            .take(4)
            .collect();
        let deadline = Instant::now() + Duration::from_secs(2);
        for index in missing.iter().copied() {
            let object = job.id.clone();
            let bytes = local(store.clone(), move |s| s.file_upload(&object, index)).await?;
            relay.put(id, &job.manifest, index, &bytes).await?;
            snapshot.uploaded.push(index);
            if Instant::now() >= deadline {
                break;
            }
        }
        snapshot.uploaded.sort_unstable();
        let changed = local(store, move |s| s.file_uploaded(&job.id, &snapshot.uploaded)).await?;
        Ok(!missing.is_empty() || changed)
    } else if let Some(&index) = job.missing.first() {
        let direct_bytes = match direct {
            Some(direct) => {
                direct
                    .file_chunk(store.clone(), &job.peer, id, &job.manifest, index)
                    .await
            }
            None => None,
        };
        let bytes = if let Some(bytes) = direct_bytes {
            bytes
        } else if let Some(bytes) = relay.get(id, &job.manifest, index).await? {
            bytes
        } else {
            anyhow::bail!("file chunk awaiting relay recovery");
        };
        local(store, move |s| s.file_received(&job.id, index, &bytes)).await?;
        Ok(true)
    } else {
        anyhow::bail!("incomplete file without missing chunks")
    }
}
