//! Exact local dirty sets; relay hints never advance stream cursors.
use super::*;
use gent_protocol::transport_watch::{Interest, MAX_INTERESTS, Subscription, VERSION};

#[derive(Default)]
pub(super) struct Hints {
    state: Mutex<State>,
    pub(super) subscription_changed: Notify,
}
#[derive(Default)]
struct State {
    passive: bool,
    interests: Vec<Interest>,
    dirty: BTreeSet<Vec<u8>>,
    full: bool,
    control: bool,
    reconnected: bool,
}
impl Hints {
    pub(super) fn subscribe(&self, streams: &[Stream]) {
        let interests: Vec<_> = streams
            .iter()
            .map(|s| Interest {
                mailbox: URL_SAFE_NO_PAD.encode(&s.group),
                outgoing: s.outgoing,
            })
            .collect();
        let mut state = self.state.lock().expect("sync hints poisoned");
        if state.interests != interests {
            state.interests = interests;
            self.subscription_changed.notify_one();
            state.full = true;
        }
    }
    pub(super) fn set_passive(&self, passive: bool) {
        self.state.lock().expect("sync hints poisoned").passive = passive;
    }
    pub(super) fn passive(&self) -> bool {
        let state = self.state.lock().expect("sync hints poisoned");
        state.passive
    }
    pub(super) fn subscription(&self, passive: bool) -> Subscription {
        let state = self.state.lock().expect("sync hints poisoned");
        let all = passive && state.interests.len() > MAX_INTERESTS;
        let end = if all {
            0
        } else {
            state.interests.len().min(MAX_INTERESTS)
        };
        Subscription {
            version: VERSION,
            all,
            interests: state.interests[..end].to_vec(),
        }
    }

    #[cfg(test)]
    fn interests(&self) -> Vec<Interest> {
        self.state
            .lock()
            .expect("sync hints poisoned")
            .interests
            .clone()
    }
    pub(super) fn all(&self) {
        let mut state = self.state.lock().expect("sync hints poisoned");
        state.full = true;
        state.control = true;
    }
    pub(super) fn reconnected(&self) {
        let mut state = self.state.lock().expect("sync hints poisoned");
        state.full = true;
        state.control = true;
        state.reconnected = true;
    }
    pub(super) fn take_reconnected(&self) -> bool {
        std::mem::take(&mut self.state.lock().expect("sync hints poisoned").reconnected)
    }
    pub(super) fn control(&self) -> bool {
        std::mem::take(&mut self.state.lock().expect("sync hints poisoned").control)
    }
    pub(super) fn changed(&self, streams: &[Interest]) -> bool {
        let mut state = self.state.lock().expect("sync hints poisoned");
        let mut changed = false;
        for stream in streams {
            if state.interests.contains(stream)
                && let Ok(group) = URL_SAFE_NO_PAD.decode(&stream.mailbox)
            {
                changed |= state.dirty.insert(group);
            }
        }
        changed
    }
    pub(super) fn take(&self) -> (bool, BTreeSet<Vec<u8>>) {
        let mut state = self.state.lock().expect("sync hints poisoned");
        (
            std::mem::take(&mut state.full),
            std::mem::take(&mut state.dirty),
        )
    }
}

pub(super) struct Schedule {
    next_full: Instant,
    pending: BTreeSet<Vec<u8>>,
    peer_repair: BTreeSet<Vec<u8>>,
    urgent: BTreeSet<Vec<u8>>,
    active: BTreeSet<Vec<u8>>,
    cursor: usize,
    pub(super) timed_repair: bool,
}
impl Default for Schedule {
    fn default() -> Self {
        Self {
            next_full: Instant::now(),
            pending: BTreeSet::new(),
            peer_repair: BTreeSet::new(),
            urgent: BTreeSet::new(),
            active: BTreeSet::new(),
            cursor: 0,
            timed_repair: false,
        }
    }
}

pub(super) struct Selection {
    pub(super) streams: Vec<Stream>,
    pub(super) peers: BTreeSet<Vec<u8>>,
}

impl Schedule {
    pub(super) fn select(
        &mut self,
        streams: &[Stream],
        hints: &Hints,
        work: &MailboxWork,
        retries: &BTreeMap<Vec<u8>, Retry>,
        connected: bool,
    ) -> Selection {
        let now = Instant::now();
        let (full, dirty) = hints.take();
        // A reconnect, explicit hint or follow-up to an active transfer can
        // carry a waiting message. Fetch those without a conditional preflight.
        self.timed_repair = now >= self.next_full
            && !full
            && dirty.is_empty()
            && self.pending.is_empty()
            && work.ready.is_empty()
            && retries.is_empty();
        self.urgent.extend(dirty.iter().cloned());
        self.pending.extend(dirty);
        self.pending.extend(work.ready.iter().cloned());
        if full || now >= self.next_full {
            if full || !connected || !hints.passive() {
                self.pending.extend(streams.iter().map(|s| s.group.clone()));
            } else {
                // A lost receipt or relay rollback needs repair while a writer
                // still owns unsigned history. Drained, subscribed streams sleep.
                self.pending.extend(work.unconfirmed.iter().cloned());
            }
            self.peer_repair.extend(
                streams
                    .iter()
                    .filter(|s| {
                        s.outgoing && !s.configuration && work.unconfirmed.contains(&s.group)
                    })
                    .map(|s| s.group.clone()),
            );
            // Small deterministic per-process jitter avoids synchronized scans.
            self.next_full = now
                + Duration::from_secs(if connected {
                    30 + u64::from(std::process::id() % 7)
                } else {
                    5
                });
        }
        // A partial peer batch can drain its uploaded suffix on the next turn.
        // Re-read the durable receipt before scheduling another attempt.
        self.peer_repair
            .retain(|g| work.unconfirmed.contains(g) && streams.iter().any(|s| &s.group == g));
        self.pending.extend(self.peer_repair.iter().cloned());
        self.pending.extend(
            retries
                .iter()
                .filter(|(g, r)| !self.active.contains(*g) && r.at <= now)
                .map(|(g, _)| g.clone()),
        );
        self.pending
            .retain(|g| streams.iter().any(|s| &s.group == g));
        self.urgent.retain(|g| self.pending.contains(g));
        self.urgent.extend(
            work.ready
                .iter()
                .filter(|g| self.pending.contains(*g))
                .cloned(),
        );
        let mut eligible = streams
            .iter()
            .enumerate()
            .cycle()
            .skip(self.cursor.min(streams.len()))
            .take(streams.len())
            .filter(|(_, s)| {
                !self.active.contains(&s.group)
                    && self.pending.contains(&s.group)
                    && retries.get(&s.group).is_none_or(|r| r.at <= now)
            })
            .map(|(index, s)| (index, s.clone()));
        // Always advance through the fair prefix. Reserve the end of a
        // large sweep for fresh work even if its stream is far past the cursor.
        let mut selected: Vec<_> = eligible.by_ref().take(32).collect();
        let mut prefix = selected.len();
        if selected.len() == 32 && !self.urgent.is_empty() {
            for candidate in eligible
                .filter(|(_, s)| self.urgent.contains(&s.group))
                .take(4)
            {
                let Some(slot) = selected[28..]
                    .iter()
                    .rposition(|(_, s)| !self.urgent.contains(&s.group))
                else {
                    break;
                };
                prefix = 28 + slot;
                selected[prefix] = candidate;
            }
        }
        if let Some((last, _)) = selected[..prefix].last() {
            self.cursor = (last + 1) % streams.len();
        }
        selected.sort_by_key(|(_, s)| !self.urgent.contains(&s.group));
        let mut peers = BTreeSet::new();
        for (_, s) in &selected {
            self.pending.remove(&s.group);
            let repair = self.peer_repair.remove(&s.group)
                || (retries.contains_key(&s.group) && work.unconfirmed.contains(&s.group));
            if s.outgoing && !s.configuration && (repair || work.ready.contains(&s.group)) {
                peers.insert(s.group.clone());
            }
        }
        Selection {
            streams: selected.into_iter().map(|(_, s)| s).collect(),
            peers,
        }
    }
    pub(super) fn urgent(&self, group: &[u8]) -> bool {
        self.urgent.contains(group)
    }
    pub(super) fn start(&mut self, group: Vec<u8>) {
        self.urgent.remove(&group);
        assert!(self.active.insert(group), "concurrent stream transfer");
    }
    pub(super) fn finish(&mut self, group: &[u8]) -> bool {
        self.active.remove(group);
        self.pending.contains(group)
    }
    pub(super) fn again(&mut self, group: Vec<u8>) {
        self.pending.insert(group);
    }
    pub(super) fn peer_progress(&mut self, group: Vec<u8>) {
        self.peer_repair.insert(group);
    }
    pub(super) fn next_full(&self) -> Instant {
        self.next_full
    }
    pub(super) fn has_ready(&self, retries: &BTreeMap<Vec<u8>, Retry>) -> bool {
        let now = Instant::now();
        self.pending
            .iter()
            .any(|g| !self.active.contains(g) && retries.get(g).is_none_or(|r| r.at <= now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn uploaded_streams_wait_for_work_receipt_hint_reconnect_or_safety_deadline() {
        let streams = [Stream {
            group: vec![1],
            outgoing: true,
            configuration: true,
        }];
        let hints = Hints::default();
        hints.subscribe(&streams);
        let mut schedule = Schedule::default();
        let retries = BTreeMap::new();
        let mut select = |queued, connected| {
            schedule
                .select(
                    &streams,
                    &hints,
                    &MailboxWork {
                        ready: queued,
                        ..Default::default()
                    },
                    &retries,
                    connected,
                )
                .streams
                .len()
        };
        assert_eq!(select(BTreeSet::new(), true), 1);
        tokio::time::advance(Duration::from_secs(5)).await;
        assert_eq!(select(BTreeSet::new(), true), 0);
        assert_eq!(select(BTreeSet::from([vec![1]]), true), 1);
        assert_eq!(select(BTreeSet::new(), true), 0);
        assert!(hints.changed(&hints.interests()));
        assert_eq!(select(BTreeSet::new(), true), 1);
        tokio::time::advance(Duration::from_secs(37)).await;
        assert_eq!(select(BTreeSet::new(), true), 1);
        hints.all();
        assert_eq!(select(BTreeSet::new(), false), 1);
        tokio::time::advance(Duration::from_secs(4)).await;
        assert_eq!(select(BTreeSet::new(), false), 0);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(select(BTreeSet::new(), false), 1);
        hints.reconnected();
        assert!(hints.take_reconnected());
        assert!(!hints.take_reconnected());
        assert_eq!(select(BTreeSet::new(), true), 1);
    }
    #[tokio::test(start_paused = true)]
    async fn acknowledged_watch_sleeps_until_a_change_or_an_unsigned_upload_needs_repair() {
        let streams: Vec<_> = (0..3)
            .map(|n| Stream {
                group: vec![n],
                outgoing: n != 0,
                configuration: n == 2,
            })
            .collect();
        let hints = Hints::default();
        hints.subscribe(&streams);
        hints.set_passive(true);
        let mut schedule = Schedule::default();
        let mut work = MailboxWork::default();
        let select = |s: &mut Schedule, w: &MailboxWork| {
            s.select(&streams, &hints, w, &BTreeMap::new(), true)
        };
        assert_eq!(select(&mut schedule, &work).streams.len(), 3);
        tokio::time::advance(Duration::from_secs(3600)).await;
        assert!(select(&mut schedule, &work).streams.is_empty());
        assert!(hints.changed(&hints.interests()[..1]));
        assert_eq!(select(&mut schedule, &work).streams[0].group, vec![0]);
        work.unconfirmed.insert(vec![2]);
        tokio::time::advance(Duration::from_secs(40)).await;
        let repair = select(&mut schedule, &work);
        assert_eq!(repair.streams.len(), 1);
        assert_eq!(repair.streams[0].group, vec![2]);
        assert!(repair.peers.is_empty());
        hints.reconnected();
        assert_eq!(select(&mut schedule, &work).streams.len(), 3);
    }

    #[test]
    fn repair_retries_uploaded_peer_batches_until_durably_confirmed() {
        let stream = Stream {
            group: vec![1],
            outgoing: true,
            configuration: false,
        };
        let streams = std::slice::from_ref(&stream);
        let hints = Hints::default();
        hints.subscribe(streams);
        let mut work = MailboxWork::default();
        work.unconfirmed.insert(stream.group.clone());
        let mut schedule = Schedule::default();
        let select = |s: &mut Schedule, w: &MailboxWork| {
            s.select(streams, &hints, w, &BTreeMap::new(), true)
        };
        assert!(select(&mut schedule, &work).peers.contains(&stream.group));
        // A sleeping recipient and a successful cloud upload incur no extra turn.
        assert!(select(&mut schedule, &work).streams.is_empty());
        hints.changed(&hints.interests());
        let hint = select(&mut schedule, &work);
        assert_eq!(hint.streams.len(), 1);
        assert!(hint.peers.is_empty());
        schedule.next_full = Instant::now();
        assert!(select(&mut schedule, &work).peers.contains(&stream.group));
        hints.reconnected();
        assert!(select(&mut schedule, &work).peers.contains(&stream.group));
        // Successful peer batches resume immediately while ciphertext remains.
        schedule.peer_progress(stream.group.clone());
        assert!(select(&mut schedule, &work).peers.contains(&stream.group));
        schedule.peer_progress(stream.group.clone());
        work.unconfirmed.clear();
        assert!(select(&mut schedule, &work).streams.is_empty());
    }

    #[test]
    fn continuously_queued_peers_cannot_starve_later_streams() {
        let streams: Vec<_> = (0..100)
            .map(|i| Stream {
                group: vec![i],
                outgoing: true,
                configuration: false,
            })
            .collect();
        let work = MailboxWork {
            ready: streams.iter().map(|s| s.group.clone()).collect(),
            ..Default::default()
        };
        let hints = Hints::default();
        let mut schedule = Schedule::default();
        let mut seen = BTreeSet::new();
        for _ in 0..4 {
            let selected = schedule
                .select(&streams, &hints, &work, &BTreeMap::new(), true)
                .streams;
            assert_eq!(selected.len(), 32);
            seen.extend(selected.into_iter().map(|s| s.group));
        }
        assert_eq!(seen.len(), 100);
    }
    #[test]
    fn exact_stream_hints_ignore_other_nodes_and_full_scan_recovers_lost_hints() {
        let streams: Vec<_> = (0..3)
            .map(|i| Stream {
                group: vec![i],
                outgoing: false,
                configuration: false,
            })
            .collect();
        let hints = Hints::default();
        hints.subscribe(&streams);
        let mut schedule = Schedule::default();
        let retries = BTreeMap::new();
        assert_eq!(
            schedule
                .select(&streams, &hints, &MailboxWork::default(), &retries, true)
                .streams
                .len(),
            3
        );
        assert!(
            schedule
                .select(&streams, &hints, &MailboxWork::default(), &retries, true)
                .streams
                .is_empty()
        );
        assert!(!hints.changed(&[Interest {
            mailbox: URL_SAFE_NO_PAD.encode([99]),
            outgoing: false
        }]));
        hints.changed(&[Interest {
            mailbox: URL_SAFE_NO_PAD.encode([1]),
            outgoing: false,
        }]);
        assert_eq!(
            schedule
                .select(&streams, &hints, &MailboxWork::default(), &retries, true)
                .streams[0]
                .group,
            vec![1]
        );
        schedule.next_full = Instant::now();
        assert_eq!(
            schedule
                .select(&streams, &hints, &MailboxWork::default(), &retries, true)
                .streams
                .len(),
            3
        );
    }
}
