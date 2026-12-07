use super::*;
use gent_crypto::{Digest, stream::Receipt};

fn snapshot(pair: &Pair, index: usize) -> Result<()> {
    let backup = pair.homes[index].path().join("backup");
    config::write_private(&backup, &[])?;
    pair.stores[index]
        .db
        .execute("VACUUM INTO ?1", [backup.to_str().unwrap()])?;
    // Exercise opening a backup that predates repair state, including schema creation.
    Connection::open(backup)?.execute_batch(
        "DROP TRIGGER link_repair_installed;
         DROP VIEW pending_mesh_repairs;
         DROP TABLE data_link_repairs;
         DROP TABLE link_repair_sessions;
         DROP TABLE link_repair_ancestry;
         DROP TABLE link_repair_schedule;
         DROP VIEW current_data_link_incidents;
         DROP TABLE data_link_incidents;
         DROP VIEW restore_fenced_wake_turns;
         DROP TABLE restore_fenced_wakes;
         DROP TABLE restore_application_fences;
         DROP TABLE restore_uncertain_messages;",
    )?;
    Ok(())
}

fn restore(pair: &mut Pair, index: usize) -> Result<()> {
    let home = pair.homes[index].path();
    // Close the real connection before swapping its quiescent, disposable database.
    pair.stores[index].db = Connection::open_in_memory()?;
    std::fs::copy(home.join("backup"), home.join("state.sqlite3"))?;
    pair.stores[index] = Store::open(home)?;
    Ok(())
}

fn installed(store: &Store) -> Result<(Vec<u8>, Vec<u8>)> {
    Ok(store
        .db
        .query_row("SELECT outgoing,incoming FROM network_links", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?)
}

fn selected(store: &Store) -> Result<Option<Uuid>> {
    Ok(store
        .db
        .query_row("SELECT generation FROM data_link_repairs", [], |r| {
            r.get::<_, [u8; 16]>(0)
        })
        .optional()?
        .map(Uuid::from_bytes))
}

fn head(store: &Store, group: &[u8]) -> Result<(u64, Digest)> {
    Ok(store.db.query_row(
        "SELECT head,head_hash FROM streams WHERE group_id=?1",
        [group],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn due(store: &Store) -> Result<Vec<u8>> {
    let (peer, wire) = store
        .next_repair_request()?
        .context("expected due repair request")?;
    let actual: String = store
        .db
        .query_row("SELECT peer FROM network_links", [], |r| r.get(0))?;
    assert_eq!(peer.to_string(), actual);
    assert!(wire.starts_with(crate::store::link_repair::MAGIC));
    Ok(wire)
}

struct Exchange {
    generation: Uuid,
    hello: Vec<u8>,
    echo: Vec<u8>,
    ack: Vec<u8>,
}

fn negotiate(pair: &mut Pair, from: usize) -> Result<Exchange> {
    let peers = pair.stores.each_ref().map(|s| s.local_node_id().to_owned());
    let to = 1 - from;
    let hello = due(&pair.stores[from])?;
    let was_selected = selected(&pair.stores[to])?;
    let challenge = pair.stores[to].accept_repair_request(&peers[from], &hello)?;
    assert!(challenge.len() <= 4096);
    assert_eq!(selected(&pair.stores[to])?, was_selected);
    let mut tampered = challenge.clone();
    *tampered.last_mut().unwrap() ^= 1;
    assert!(
        pair.stores[from]
            .confirm_repair_request(&peers[to], &hello, &tampered)
            .is_err()
    );
    assert!(
        pair.stores[to]
            .accept_repair_request(&peers[from], &[0; 16 * 1024 + 1])
            .is_err()
    );
    assert!(
        pair.stores[to]
            .accept_repair_request(&peers[to], &hello)
            .is_err()
    );
    pair.stores[from].confirm_repair_request(&peers[to], &hello, &challenge)?;
    let echo = due(&pair.stores[from])?;
    assert_ne!(hello, echo);
    assert!(
        pair.stores[from]
            .confirm_repair_request(&peers[to], &echo, &challenge)
            .is_err()
    );
    let lost = pair.stores[to].accept_repair_request(&peers[from], &echo)?;
    assert!(lost.len() <= 4096);
    pair.reopen(from);
    pair.reopen(to);
    pair.stores[from]
        .db
        .execute("UPDATE link_repair_schedule SET due=0", [])?;
    assert_eq!(due(&pair.stores[from])?, echo);
    let ack = pair.stores[to].accept_repair_request(&peers[from], &echo)?;
    pair.stores[from].confirm_repair_request(&peers[to], &echo, &ack)?;
    let generation = selected(&pair.stores[from])?.unwrap();
    assert_eq!(Some(generation), selected(&pair.stores[to])?);
    Ok(Exchange {
        generation,
        hello,
        echo,
        ack,
    })
}

fn cutover(pair: &mut Pair) -> Result<()> {
    let peers = pair.stores.each_ref().map(|s| s.local_node_id().to_owned());
    for _ in 0..12 {
        for s in &mut pair.stores {
            s.mesh_tick()?;
        }
        for (i, peer) in peers.iter().enumerate() {
            for pkt in pair.stores[i].direct_mesh_outgoing()? {
                let receipt = pair.stores[1 - i].receive_direct_mesh(peer, &pkt)?;
                pair.stores[i].direct_mesh_finished(&receipt)?;
                pair.stores[1 - i].direct_mesh_receipt_published(pkt.group())?;
            }
        }
        if pair.stores.iter().all(|s| {
            !s.db
                .prepare("SELECT 1 FROM pending_mesh_repairs")
                .unwrap()
                .exists([])
                .unwrap()
        }) {
            let (a, b) = installed(&pair.stores[0])?;
            assert_eq!(installed(&pair.stores[1])?, (b, a));
            return Ok(());
        }
    }
    anyhow::bail!("mesh did not install both repair directions")
}

fn advance(pair: &mut Pair) -> Result<Receipt> {
    pair.send(vec![])?;
    pair.pump();
    pair.stores[1].transport_receipt(&pair.group(), false)
}

#[tokio::test]
async fn divergent_restored_writer_rotates_twice_from_one_backup() -> Result<()> {
    let mut p = Pair::new().await;
    let peers = p.stores.each_ref().map(|s| s.local_node_id().to_owned());
    let original = installed(&p.stores[0])?;
    let group = original.0.as_slice();
    snapshot(&p, 0)?;
    let first = advance(&mut p)?;
    let earlier = advance(&mut p)?;
    let current = advance(&mut p)?;
    assert!(current.sequence() > earlier.sequence());
    p.stores[1].db.execute(
        "DELETE FROM stream_seen WHERE group_id=?1 AND sequence=?2",
        params![group, earlier.sequence()],
    )?;
    let mut previous: Option<Exchange> = None;
    let mut used = vec![original.0.clone(), original.1.clone()];
    for _ in 0..2 {
        restore(&mut p, 0)?;
        assert_eq!(installed(&p.stores[0])?, original);
        let healthy_base = installed(&p.stores[1])?;
        let old = p.send(vec![])?["message_id"].as_str().unwrap().to_owned();
        p.stores[0].data_prepare(group)?;
        let fork = head(&p.stores[0], group)?;
        assert_eq!(first.sequence(), fork.0);
        assert_ne!(first.digest(), fork.1);
        assert!(
            p.stores[0]
                .transport_confirm(group, false, Some(&earlier))
                .is_err()
        );
        assert_eq!(
            p.stores[0].data_link_rollback(&peers[1])?.unwrap().receipt,
            earlier
        );
        assert_eq!(
            p.agent(
                0,
                AgentOp::MessageStatus {
                    message_id: old.clone()
                }
            )?["state"],
            "indeterminate"
        );
        let fresh = p.send(vec![])?["message_id"].as_str().unwrap().to_owned();
        if let Some(old) = &previous {
            // The archived signed receipt and real old MLS groups still exist. A
            // missing link from this actual successor makes the ancestor unusable.
            p.stores[1]
                .db
                .execute("UPDATE link_repair_ancestry SET successor_out=NULL", [])?;
            assert!(
                p.stores[1]
                    .accept_repair_request(&peers[0], &old.hello)
                    .unwrap_err()
                    .to_string()
                    .contains("not an installed ancestor")
            );
            p.stores[1].db.execute(
                "UPDATE link_repair_ancestry SET successor_out=?1",
                [&healthy_base.0],
            )?;
            assert!(
                p.stores[1]
                    .accept_repair_request(&peers[0], &old.echo)
                    .is_err()
            );
            assert!(
                p.stores[0]
                    .confirm_repair_request(&peers[1], &old.echo, &old.ack)
                    .is_err()
            );
            assert_eq!(installed(&p.stores[1])?, healthy_base);
        }
        let exchange = negotiate(&mut p, 0)?;
        if let Some(old) = &previous {
            assert_ne!(exchange.generation, old.generation);
        }
        for (index, expected) in [original.clone(), healthy_base].iter().enumerate() {
            let pins: (Vec<u8>, Vec<u8>) = p.stores[index].db.query_row(
                "SELECT old_outgoing,old_incoming FROM data_link_repairs",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!(&pins, expected);
        }
        assert_eq!(head(&p.stores[0], group)?, fork);
        assert!(
            !p.stores[0]
                .db
                .prepare("SELECT 1 FROM stream_confirmed WHERE group_id=?1 AND sequence>=?2")?
                .exists(params![group, earlier.sequence()])?
        );
        cutover(&mut p)?;
        let (a, b) = installed(&p.stores[0])?;
        assert!(a != b && !used.contains(&a) && !used.contains(&b));
        used.extend([a, b]);
        advance(&mut p)?;
        let inbox = p.agent(1, AgentOp::Inbox)?;
        let entries = inbox.as_array().unwrap();
        assert!(entries.iter().any(|m| m["id"] == fresh));
        assert!(entries.iter().all(|m| m["id"] != old));
        previous = Some(exchange);
    }
    Ok(())
}

#[tokio::test]
async fn restored_receiver_uses_confirmed_checkpoint_after_history_retirement() -> Result<()> {
    let mut p = Pair::new().await;
    let group = p.group();
    snapshot(&p, 1)?;
    let earlier = advance(&mut p)?;
    let latest = advance(&mut p)?;
    p.stores[0].transport_confirm(&group, false, Some(&latest))?;
    p.stores[0].db.execute(
        "DELETE FROM stream_seen WHERE group_id=?1 AND sequence=?2",
        params![group, earlier.sequence()],
    )?;
    assert!(
        !p.stores[0]
            .db
            .prepare(
                "SELECT 1 FROM stream_outbox WHERE group_id=?1 AND sequence=?2 AND length(packet)>0"
            )?
            .exists(params![group, earlier.sequence()])?
    );
    let mut previous = None;
    for _ in 0..2 {
        restore(&mut p, 1)?;
        assert!(
            p.stores[1]
                .check_historical_reader_receipt(&group, &earlier)
                .is_err()
        );
        let before = head(&p.stores[1], &group)?;
        let exchange = negotiate(&mut p, 1)?;
        assert_ne!(previous, Some(exchange.generation));
        previous = Some(exchange.generation);
        assert_eq!(head(&p.stores[1], &group)?, before);
        cutover(&mut p)?;
        advance(&mut p)?;
    }
    Ok(())
}

#[tokio::test]
async fn simultaneous_independent_incidents_converge() -> Result<()> {
    let mut p = Pair::new().await;
    let peers = p.stores.each_ref().map(|s| s.local_node_id().to_owned());
    let (left, right) = installed(&p.stores[0])?;
    let groups = [left, right];
    let original = [
        head(&p.stores[0], &groups[0])?,
        head(&p.stores[1], &groups[1])?,
    ];
    let message = p.send(vec![])?["message_id"].as_str().unwrap().to_owned();
    p.pump();
    p.agent(
        1,
        AgentOp::Ack {
            message_id: message,
        },
    )?;
    p.pump();
    let receipts = [
        p.stores[1].transport_receipt(&groups[0], false)?,
        p.stores[0].transport_receipt(&groups[1], false)?,
    ];
    // Model independent partial restores of the outgoing streams only. Each opposing
    // reader still has a real independently authenticated later checkpoint.
    for (i, (sequence, digest)) in original.iter().enumerate() {
        assert!(receipts[i].sequence() > *sequence);
        p.stores[i].db.execute(
            "UPDATE streams SET head=?2,head_hash=?3 WHERE group_id=?1",
            params![groups[i], sequence, digest],
        )?;
        assert!(
            p.stores[i]
                .transport_confirm(&groups[i], false, Some(&receipts[i]))
                .is_err()
        );
    }
    let hellos = [due(&p.stores[0])?, due(&p.stores[1])?];
    let challenges = [
        p.stores[1].accept_repair_request(&peers[0], &hellos[0])?,
        p.stores[0].accept_repair_request(&peers[1], &hellos[1])?,
    ];
    for i in 0..2 {
        p.stores[i].confirm_repair_request(&peers[1 - i], &hellos[i], &challenges[i])?;
    }
    let echoes = [due(&p.stores[0])?, due(&p.stores[1])?];
    let acks = [
        p.stores[1].accept_repair_request(&peers[0], &echoes[0])?,
        p.stores[0].accept_repair_request(&peers[1], &echoes[1])?,
    ];
    for i in 0..2 {
        p.stores[i].confirm_repair_request(&peers[1 - i], &echoes[i], &acks[i])?;
    }
    assert!(selected(&p.stores[0])?.is_some());
    assert_eq!(selected(&p.stores[0])?, selected(&p.stores[1])?);
    cutover(&mut p)?;
    Ok(())
}

#[tokio::test]
async fn expired_challenge_and_a_peer_without_independent_history_cannot_select() -> Result<()> {
    let mut p = Pair::new().await;
    let peers = p.stores.each_ref().map(|s| s.local_node_id().to_owned());
    snapshot(&p, 0)?;
    snapshot(&p, 1)?;
    let receipt = advance(&mut p)?;
    restore(&mut p, 0)?;
    assert!(
        p.stores[0]
            .transport_confirm(receipt.group(), false, Some(&receipt))
            .is_err()
    );
    let hello = due(&p.stores[0])?;
    let challenge = p.stores[1].accept_repair_request(&peers[0], &hello)?;
    p.stores[0].confirm_repair_request(&peers[1], &hello, &challenge)?;
    let echo = due(&p.stores[0])?;
    p.stores[1]
        .db
        .execute("UPDATE link_repair_sessions SET expires=0", [])?;
    assert!(
        p.stores[1]
            .accept_repair_request(&peers[0], &echo)
            .unwrap_err()
            .to_string()
            .contains("challenge expired")
    );
    let _renewed = p.stores[1].accept_repair_request(&peers[0], &hello)?;
    assert!(p.stores[1].accept_repair_request(&peers[0], &echo).is_err());
    assert!(selected(&p.stores[1])?.is_none());
    restore(&mut p, 1)?;
    assert!(
        p.stores[1]
            .accept_repair_request(&peers[0], &hello)
            .unwrap_err()
            .to_string()
            .contains("independent peer history")
    );
    assert!(selected(&p.stores[1])?.is_none());
    Ok(())
}
