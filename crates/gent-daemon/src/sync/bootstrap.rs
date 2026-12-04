//! Direct encrypted peer setup shares the existing authenticated relay. A
//! stored receiver receipt acknowledges durable local admission, not a hint.
use super::*;

pub(super) async fn sync(store: SharedStore, relay: &Relay) -> Result<bool> {
    let mut progressed = false;
    let mut error = None;
    let outgoing = local(store.clone(), |s| s.direct_mesh_outgoing()).await?;
    for packet in outgoing {
        match send(store.clone(), relay, packet).await {
            Ok(changed) => progressed |= changed,
            Err(e) => {
                error.get_or_insert(e);
            }
        }
    }
    let incoming = local(store.clone(), |s| s.direct_mesh_incoming()).await?;
    for (peer, group) in incoming {
        match receive(store.clone(), relay, peer, group).await {
            Ok(changed) => progressed |= changed,
            Err(e) => {
                error.get_or_insert(e);
            }
        }
    }
    error.map_or(Ok(progressed), Err)
}

async fn send(store: SharedStore, relay: &Relay, packet: Packet) -> Result<bool> {
    let group = packet.group().to_vec();
    let scope = local(store.clone(), move |s| {
        s.transport_scope(&[s.mesh_outgoing_peer(&group)?])
    })
    .await?;
    let relay = relay.with_scope(scope);
    if let Some(receipt) = relay.checkpoint(packet.group()).await? {
        let saved = receipt.clone();
        local(store.clone(), move |s| s.direct_mesh_confirm(&saved)).await?;
        relay.put_checkpoint(&receipt, true).await?;
        local(store.clone(), move |s| s.direct_mesh_finished(&receipt)).await?;
        Ok(true)
    } else {
        relay.put(&packet).await?;
        Ok(false)
    }
}

async fn receive(store: SharedStore, relay: &Relay, peer: String, group: Vec<u8>) -> Result<bool> {
    let sender = peer.clone();
    let scope = local(store.clone(), move |s| s.transport_scope(&[sender])).await?;
    let relay = relay.with_scope(scope);
    let mut progressed = false;
    let id = group.clone();
    let receipt = local(store.clone(), move |s| s.direct_mesh_receipt(&id)).await?;
    let receipt = if let Some(receipt) = receipt {
        receipt
    } else if let Some(packet) = relay.get(&group, 0).await? {
        progressed = true;
        local(store.clone(), move |s| {
            s.receive_direct_mesh(&peer, &packet)
        })
        .await?
    } else {
        return Ok(false);
    };
    relay.put_checkpoint(&receipt, false).await?;
    local(store.clone(), move |s| {
        s.direct_mesh_receipt_published(&group)
    })
    .await?;
    Ok(progressed)
}
