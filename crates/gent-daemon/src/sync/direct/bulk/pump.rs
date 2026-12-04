//! Independent of the metadata sync loop. Each accepted transfer receives a
//! bounded turn; a failed route cools down without blocking another job.
use super::*;
use crate::store::direct_files::{DirectFileJob, VerifiedReceiver, retryable_file_io};
use std::collections::VecDeque;
use wire::{Access, Op};

const PAGE: usize = 16;
const QUANTUM: u64 = 128 * 1024 * 1024;
const RETRY: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_secs(1);

struct Turn {
    window: usize,
    verified: Option<Arc<VerifiedReceiver>>,
}

impl Default for Turn {
    fn default() -> Self {
        Self {
            window: 64 * 1024,
            verified: None,
        }
    }
}

fn check_local(s: &Store, job: &DirectFileJob) -> Result<()> {
    let settings = s.direct_settings()?;
    ensure!(
        settings.udp && matches!(settings.direct, config::Direct::Auto),
        "direct UDP disabled"
    );
    s.direct_file_check(&job.peer, &job.message_id, job.size, false)
}

impl Turn {
    async fn verify_local(&mut self, store: SharedStore, job: &DirectFileJob) -> Result<()> {
        let needs_scan = self.verified.is_none();
        let current = job.clone();
        let sink = local(store.clone(), move |s| {
            check_local(s, &current)?;
            needs_scan
                .then(|| s.direct_file_sink(&current.peer, &current.message_id, current.size))
                .transpose()
        })
        .await;
        let sink = match sink {
            Ok(Some(sink)) => sink,
            Ok(None) => return Ok(()),
            Err(error) => {
                self.verified = None;
                return Err(error);
            }
        };
        let (alive, cancellation) = watch::channel(());
        let mut verification = tokio::task::spawn_blocking(move || {
            sink.verify_while(|| cancellation.has_changed().is_ok())
        });
        let result = loop {
            tokio::select! {
                result = &mut verification => break result?,
                _ = tokio::time::sleep(wire::CHECK) => {
                    let current = job.clone();
                    let check = local(store.clone(), move |s| check_local(s, &current)).await;
                    if let Err(error) = check {
                        drop(alive);
                        let _ = verification.await?;
                        return Err(error);
                    }
                }
            }
        };
        self.verified = Some(Arc::new(disk_result(store, job, job.size, result).await?));
        Ok(())
    }

    fn observe(&mut self, elapsed: Duration) {
        if elapsed < Duration::from_secs(1) {
            self.window = (self.window * 4).min(wire::MAX_RANGE);
        } else if elapsed > Duration::from_secs(4) {
            self.window = (self.window / 2).max(32 * 1024);
        }
    }
}

// Local filesystem errors must reach the job status. Retrying an occupied
// destination or a damaged prefix would repeatedly fetch the same range.
async fn disk_result<T>(
    store: SharedStore,
    job: &DirectFileJob,
    offset: u64,
    result: Result<T>,
) -> Result<T> {
    if let Err(error) = &result
        && !retryable_file_io(error)
    {
        let job = job.clone();
        local(store, move |s| {
            s.direct_file_check(&job.peer, &job.message_id, offset, false)?;
            s.direct_file_fail(
                &job.peer,
                &job.message_id,
                false,
                "destination unavailable; check free space, permissions and existing output",
            )
        })
        .await?;
    }
    result
}

impl Direct {
    pub(crate) async fn file_transfer_worker(self: Arc<Self>, store: SharedStore) {
        if self.bulk.is_none() {
            return;
        }
        let mut cursor = None::<String>;
        let mut page = VecDeque::new();
        let mut running = BTreeSet::new();
        let mut retry = BTreeMap::new();
        let mut turns = BTreeMap::<String, Turn>::new();
        let mut seen = BTreeSet::new();
        let mut tasks = JoinSet::new();
        loop {
            let mut scanned = false;
            while running.len() < WORKERS {
                if page.is_empty() {
                    // After reaching the end, wait for work or for one of the
                    // running jobs. Don't spin on a table full of cooling jobs.
                    if scanned && cursor.is_none() {
                        break;
                    }
                    let after = cursor.clone();
                    let Ok(jobs) = local(store.clone(), move |s| {
                        s.direct_file_jobs(after.as_deref(), PAGE)
                    })
                    .await
                    else {
                        cursor = None;
                        break;
                    };
                    scanned = true;
                    cursor = if jobs.len() == PAGE {
                        jobs.last().map(|j| j.message_id.clone())
                    } else {
                        None
                    };
                    seen.extend(jobs.iter().map(|j| j.message_id.clone()));
                    if cursor.is_none() {
                        turns.retain(|id, _| running.contains(id) || seen.contains(id));
                        seen.clear();
                    }
                    page.extend(jobs);
                    if page.is_empty() {
                        break;
                    }
                }
                let job = page.pop_front().expect("nonempty transfer page");
                if retry.contains_key(&job.message_id) || !running.insert(job.message_id.clone()) {
                    continue;
                }
                let direct = self.clone();
                let shared = store.clone();
                let mut turn = turns.remove(&job.message_id).unwrap_or_default();
                tasks.spawn(async move {
                    let result = direct.pull_turn(shared, &job, &mut turn).await;
                    (job.message_id, result.is_ok(), turn)
                });
            }
            tokio::select! {
                Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                    let Ok((id, success, turn)) = result else { return };
                    turns.insert(id.clone(), turn);
                    running.remove(&id);
                    if !success { retry.insert(id, Instant::now() + RETRY); }
                }
                _ = tokio::time::sleep(POLL) => {}
            }
            retry.retain(|_, until| *until > Instant::now());
        }
    }

    async fn pull_turn(
        &self,
        store: SharedStore,
        job: &DirectFileJob,
        turn: &mut Turn,
    ) -> Result<()> {
        let finalizing = !job.complete && !job.cancelled && job.offset == job.size;
        if finalizing && job.size > 0 {
            // All bytes are already private and durable. Verifying those bytes
            // uses local authority only; the peer may be offline or have a new endpoint.
            turn.verify_local(store.clone(), job).await?;
        }
        let conn = tokio::time::timeout(
            CONNECT,
            self.range_connection(store.clone(), job.peer.clone()),
        )
        .await??;
        let access = Access {
            peer: job.peer.clone(),
            message: job.message_id.clone(),
            endpoint: conn.remote_id(),
        };
        if job.cancelled || job.complete {
            turn.verified = None;
            let op = if job.cancelled {
                Op::Cancel
            } else {
                Op::Complete
            };
            wire::request(&conn, store.clone(), &access, op, job.size, 0).await?;
            access.admit(store.clone()).await?;
            return access
                .apply(store, |s, a| s.direct_file_acked(&a.peer, &a.message))
                .await;
        }

        if finalizing {
            if job.size == 0 && turn.verified.is_none() {
                // Acquire the bilateral grant and admit creation of an empty reservation.
                wire::request(&conn, store.clone(), &access, Op::Read, 0, 0).await?;
                access.admit(store.clone()).await?;
                turn.verify_local(store.clone(), job).await?;
            }
            let verified = turn.verified.clone().context("missing verified receiver")?;
            // A current source stamp, signed transfer grant and online admission
            // are required after verification, even if this is a reconnect.
            wire::request(&conn, store.clone(), &access, Op::Read, job.size, 0).await?;
            access.check(store.clone(), job.size, false).await?;
            let size = job.size;
            let finish = access
                .apply(store, move |s, a| {
                    s.direct_file_finish(&a.peer, &a.message, size, &verified)
                })
                .await;
            if finish.is_ok()
                || finish
                    .as_ref()
                    .is_err_and(|e| e.is::<crate::store::direct_files::ReverifyReceiver>())
            {
                turn.verified = None;
            }
            return finish;
        }

        let mut offset = job.offset;
        let slice_start = Instant::now();
        loop {
            if offset == 0 {
                // The first receiver preparation can create a reservation on disk.
                access.admit(store.clone()).await?;
            }
            let sink = access
                .apply(store.clone(), move |s, a| {
                    s.direct_file_sink(&a.peer, &a.message, offset)
                })
                .await?;
            let remaining = job
                .size
                .checked_sub(offset)
                .context("invalid persisted transfer offset")?;
            let len = remaining.min(turn.window as u64) as usize;
            let (data, elapsed) =
                wire::request(&conn, store.clone(), &access, Op::Read, offset, len).await?;
            access.check(store.clone(), offset, false).await?;
            let appended = tokio::task::spawn_blocking(move || sink.append(&data)).await?;
            let checkpoint = disk_result(store.clone(), job, offset, appended).await?;
            access.admit(store.clone()).await?;
            access
                .apply(store.clone(), move |s, a| {
                    s.direct_file_advance(&a.peer, &a.message, offset, checkpoint)
                })
                .await?;
            self.metrics
                .bulk_received
                .fetch_add(len as u64, Ordering::Relaxed);
            offset = offset
                .checked_add(len as u64)
                .context("file cursor overflow")?;
            turn.observe(elapsed);
            if offset == job.size
                || offset - job.offset >= QUANTUM
                || slice_start.elapsed() >= Duration::from_secs(8)
            {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
impl Direct {
    pub(crate) async fn check_offline_file_verification(
        &self,
        store: SharedStore,
        job: DirectFileJob,
        cancel: gent_protocol::Request,
    ) -> Result<()> {
        let mut turn = Turn::default();
        // No peer locator is installed. Both actual worker turns must stop
        // before publication, preserving precisely the same disk witness.
        assert!(
            self.pull_turn(store.clone(), &job, &mut turn)
                .await
                .is_err()
        );
        let witness = turn
            .verified
            .clone()
            .context("offline scan did not finish")?;
        assert!(
            self.pull_turn(store.clone(), &job, &mut turn)
                .await
                .is_err()
        );
        assert!(Arc::ptr_eq(&witness, turn.verified.as_ref().unwrap()));
        assert!(matches!(
            local(store.clone(), move |s| Ok(s.handle(cancel))).await?,
            gent_protocol::Response::Ok(_)
        ));
        assert!(turn.verify_local(store, &job).await.is_err());
        assert!(turn.verified.is_none());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_grows_across_turns_with_slow_admission_and_shrinks_for_slow_payload() {
        let mut turn = Turn::default();
        for _ in 0..4 {
            // Simulate 2s of admission and disk overhead and 100ms on the wire.
            // Only the latter is measured by wire::request.
            let overhead = Duration::from_secs(2);
            let turn_time = overhead + Duration::from_millis(100);
            turn.observe(turn_time - overhead);
        }
        assert_eq!(turn.window, wire::MAX_RANGE);
        turn.observe(Duration::from_secs(5));
        assert_eq!(turn.window, wire::MAX_RANGE / 2);
        for _ in 0..20 {
            turn.observe(Duration::from_secs(10));
        }
        assert_eq!(turn.window, 32 * 1024);
    }
}
