//! Bounded, per-stream transfers. A local send or relay notification can
//! interrupt batch admission without cancelling a transfer or its checkpoint.
use super::*;
use futures_util::stream::BoxStream;
use tokio::task::JoinSet;

const PARALLEL: usize = 4;
// Keep capacity for new work when every regular worker is waiting on a peer.
const MAX_ACTIVE: usize = PARALLEL + 2;
type Finished = (Vec<u8>, TransferRoute, transfer::State, Result<Option<u64>>);

#[derive(Default)]
pub(super) struct Flights {
    running: JoinSet<Finished>,
    pub(super) checkpoints: BTreeMap<Vec<u8>, transfer::State>,
}

pub(super) struct Turn {
    waiting: BTreeSet<Vec<u8>>,
    peer_work: BTreeSet<Vec<u8>>,
    checks: BoxStream<'static, (Stream, sweep::Check)>,
    store: SharedStore,
    relay: Relay,
    health: Arc<health::Health>,
    peers: transfer::Peers,
    interrupted: bool,
}

impl Turn {
    pub(super) fn new(
        selected: schedule::Selection,
        timed_repair: bool,
        support: Arc<batch::Support>,
        store: SharedStore,
        relay: Relay,
        health: Arc<health::Health>,
        peers: transfer::Peers,
    ) -> Self {
        let waiting = selected.streams.iter().map(|s| s.group.clone()).collect();
        let checks = sweep::select(
            selected.streams,
            timed_repair,
            support,
            store.clone(),
            relay.clone(),
            health.clone(),
        );
        Self {
            waiting,
            peer_work: selected.peers,
            checks,
            store,
            relay,
            health,
            peers,
            interrupted: false,
        }
    }

    // Only a read-only bulk probe may be dropped. Unstarted work keeps its
    // priority and any outstanding repair obligation on the next selection.
    pub(super) fn reschedule(self, schedule: &mut schedule::Schedule) -> bool {
        for group in self.waiting {
            if self.peer_work.contains(&group) {
                schedule.peer_progress(group.clone());
            }
            schedule.again(group);
        }
        self.interrupted
    }

    fn transfer(
        &self,
        entry: Stream,
        check: sweep::Check,
        mut checkpoint: transfer::State,
    ) -> impl Future<Output = Finished> + Send + 'static + use<> {
        let group = entry.group.clone();
        let store = self.store.clone();
        let relay = self.relay.clone();
        let health = self.health.clone();
        let peers = self.peers.clone();
        let mailbox_route = if entry.outgoing {
            TransferRoute::MailboxWrite
        } else {
            TransferRoute::MailboxRead
        };
        let peer_work = self.peer_work.contains(&group);
        async move {
            if matches!(check, sweep::Check::Current) {
                health.idle(&group);
                return (group, mailbox_route, checkpoint, Ok(None));
            }
            if matches!(check, sweep::Check::RestoreCheckpoint) {
                checkpoint.forget_publication();
            }
            let relay = match relay.for_stream(store.clone(), entry.clone()).await {
                Ok(relay) => relay,
                Err(error) => return (group, mailbox_route, checkpoint, Err(error)),
            };
            checkpoint.collect_direct().await;
            let mut prepared = transfer::Prepared::default();
            if peer_work
                && let Some(result) = peers
                    .transfer(
                        &store,
                        &relay,
                        &entry,
                        &health,
                        &mut prepared,
                        &mut checkpoint,
                    )
                    .await
                && !matches!(result, Ok(None))
            {
                return (group, TransferRoute::Peer, checkpoint, result);
            }
            let result =
                transfer::run(store, relay, entry, health, &mut prepared, &mut checkpoint).await;
            (group, mailbox_route, checkpoint, result)
        }
    }
}

impl Flights {
    pub(super) async fn next(
        &mut self,
        turn: &mut Turn,
        schedule: &mut schedule::Schedule,
        wakeup: &Notify,
    ) -> Option<Finished> {
        loop {
            let active = self.running.len();
            if active == 0 && turn.waiting.is_empty() {
                return None;
            }
            let admit = active < PARALLEL
                || (active < MAX_ACTIVE && turn.waiting.iter().any(|g| schedule.urgent(g)));
            tokio::select! {
                biased;
                done = self.running.join_next(), if active != 0 => {
                    return Some(done.expect("active transfer").expect("transfer task failed"));
                }
                item = turn.checks.next(), if admit && !turn.waiting.is_empty() => {
                    let (entry, check) = item.expect("one check per selected stream");
                    turn.waiting.remove(&entry.group);
                    schedule.start(entry.group.clone());
                    let checkpoint = self.checkpoints.remove(&entry.group).unwrap_or_default();
                    self.running.spawn(turn.transfer(entry, check, checkpoint));
                }
                () = wakeup.notified(), if active < MAX_ACTIVE => {
                    turn.interrupted = true;
                    return None;
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
