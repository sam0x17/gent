//! Bounded ordered bursts amortize relay bookkeeping without starving peers.
use super::*;
mod checkpoints;
pub(super) mod outgoing;
pub(super) use checkpoints::State;
pub(crate) use outgoing::Prepared;

const TIME_SLICE: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(super) struct Peers {
    pub(super) direct: Option<Arc<direct::Direct>>,
    pub(super) wss: notifications::wss::Wss,
}

impl Peers {
    pub(super) async fn transfer(
        &self,
        store: &SharedStore,
        relay: &Relay,
        entry: &Stream,
        health: &health::Health,
        prepared: &mut Prepared,
        state: &mut State,
    ) -> Option<Result<Option<u64>>> {
        let direct = match &self.direct {
            Some(direct) => {
                direct
                    .transfer(store.clone(), entry, health, prepared)
                    .await
            }
            None => None,
        };
        let result = match direct {
            Some(result) => result,
            None => self.wss.transfer(store, entry, health, prepared).await?,
        };
        Some(result.map(|delivery| {
            delivery.map(|confirmed| {
                state.retire_direct(relay, &confirmed.receipt);
                confirmed.last
            })
        }))
    }
}

pub(super) async fn run(
    store: SharedStore,
    relay: Relay,
    entry: Stream,
    health: Arc<health::Health>,
    prepared: &mut Prepared,
    state: &mut State,
) -> Result<Option<u64>> {
    let group = entry.group;
    let mut last = None;
    if entry.outgoing {
        let mut remote = relay.state(&group).await?;
        let received = remote.receipt.take();
        let published = received.as_ref().map(Receipt::sequence);
        let relay_next = remote.next;
        let g = group.clone();
        let (confirmed, first) = local(store.clone(), move |store| {
            let (confirmed, advanced) =
                store.transport_confirmation(&g, entry.configuration, received.as_ref())?;
            if !entry.configuration
                && advanced
                && let Some(receipt) = &confirmed
            {
                store.sync_health.record_transport(
                    &g,
                    health::TransportPath::Mailbox,
                    health::TransportEvidence::SignedReceipt,
                    receipt.sequence(),
                );
            }
            let floor = confirmed.as_ref().map_or(0, |r| r.sequence() + 1);
            let first = store.relay_upload_start(&g, relay_next, floor)?;
            Ok((confirmed, first))
        })
        .await?;
        if let Some(receipt) = confirmed {
            if !entry.configuration {
                state.restore_witness(&relay, &receipt, published).await?;
            }
            // Only verified receiver evidence permits retirement. Restore it
            // before preparing packets so full queues can recover.
            let restore = remote.restore_floor(&receipt);
            state.publish(&relay, &receipt, true, restore).await?;
        }
        return outgoing::run(
            store,
            &relay,
            &group,
            entry.configuration,
            first,
            &health,
            prepared,
        )
        .await;
    } else {
        let initial = if !entry.configuration && state.publication_unknown() {
            Some(relay.state(&group).await?)
        } else {
            None
        };
        if let Some(witness) = initial.as_ref().and_then(|r| r.receipt.clone()) {
            let g = group.clone();
            local(store.clone(), move |s| {
                s.check_historical_reader_receipt(&g, &witness)
            })
            .await?;
        }
        let g = group.clone();
        let (mut next, receipt) = local(store.clone(), move |store| {
            let next = if entry.configuration {
                store.sync_next(&g)?
            } else {
                store.data_next(&g)?
            };
            Ok((next, store.transport_receipt(&g, entry.configuration)?))
        })
        .await?;
        let was_published = state.matches(&receipt);
        state.publish(&relay, &receipt, false, false).await?;
        let mut latest = None;
        let deadline = Instant::now() + TIME_SLICE;
        // Commit each packet separately. On a later failure, publish the last
        // accepted checkpoint before returning the error; never skip a gap.
        let result: Result<()> = async {
            let mut packets = relay.get_batch(&group, next).await?;
            if packets.is_empty() {
                health.idle(&group);
                // Bulk sweeps skip current streams before reaching this path.
                // A legacy relay or a single idle stream still needs to detect
                // loss of just the checkpoint, with no new packets or hints.
                if !entry.configuration || was_published {
                    let position_after_fetch = !entry.configuration && initial.is_none();
                    let (saved, relay_next) = if entry.configuration {
                        (relay.checkpoint(&group).await?, next)
                    } else {
                        let remote = match initial {
                            Some(remote) => remote,
                            None => relay.state(&group).await?,
                        };
                        (remote.receipt, remote.next)
                    };
                    if saved.as_ref() != Some(&receipt) {
                        if !entry.configuration
                            && let Some(witness) = saved
                        {
                            let g = group.clone();
                            local(store.clone(), move |s| {
                                s.check_historical_reader_receipt(&g, &witness)
                            })
                            .await?;
                        }
                        if was_published {
                            state.publish(&relay, &receipt, false, true).await?;
                        }
                    }
                    if relay_next > next {
                        // A write can land between an empty batch and the
                        // position read. Try the same cursor once in that case.
                        // A real gap still backs off without advancing it.
                        if position_after_fetch {
                            packets = relay.get_batch(&group, next).await?;
                        }
                        ensure!(
                            !packets.is_empty(),
                            "mailbox prefix unavailable; waiting for signed reader checkpoint"
                        );
                    }
                }
            }
            for packet in packets {
                let sequence = packet.sequence();
                let g = group.clone();
                let receipt = local(store.clone(), move |store| {
                    if entry.configuration {
                        store.sync_receive(&packet)?;
                    } else {
                        store.data_receive(&packet)?;
                    }
                    store.transport_receipt(&g, entry.configuration)
                })
                .await?;
                ensure!(
                    receipt.sequence() >= next,
                    "received packet did not advance the stream"
                );
                let accepted = receipt.sequence();
                if !entry.configuration {
                    health.record_transport(
                        &group,
                        health::TransportPath::Mailbox,
                        health::TransportEvidence::ReceivedPacket,
                        sequence,
                    );
                }
                latest = Some(receipt);
                health.progress(&group, false, crate::store::now());
                last = Some(accepted);
                next = accepted.checked_add(1).context("relay position overflow")?;
                if Instant::now() >= deadline {
                    break;
                }
            }
            Ok(())
        }
        .await;
        if let Some(receipt) = latest {
            state.publish(&relay, &receipt, false, false).await?;
        }
        result?;
    }
    Ok(last)
}
