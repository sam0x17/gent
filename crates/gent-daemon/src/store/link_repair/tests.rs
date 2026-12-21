use super::*;
use gent_crypto::{Digest, stream::Receipt};

fn capture(pair: &Pair, index: usize) -> Result<()> {
    let backup = pair.homes[index].path().join("backup");
    config::write_private(&backup, &[])?;
    pair.stores[index]
        .db
        .execute("VACUUM INTO ?1", [backup.to_str().unwrap()])?;
    Ok(())
}

fn snapshot(pair: &Pair, index: usize) -> Result<()> {
    capture(pair, index)?;
    let backup = pair.homes[index].path().join("backup");
    // Exercise opening a backup that predates repair state, including schema creation.
    Connection::open(backup)?.execute_batch(
        "DROP TRIGGER link_repair_installed;
         DROP VIEW pending_mesh_repairs;
         DROP VIEW link_repair_work;
         DROP VIEW current_link_repair_probes;
         DROP TABLE link_repair_probes;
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

struct Challenge {
    hello: Vec<u8>,
    response: Vec<u8>,
}

fn exchange_challenge(pair: &Pair, from: usize) -> Result<Challenge> {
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
    Ok(Challenge {
        hello,
        response: challenge,
    })
}

fn negotiate(pair: &mut Pair, from: usize) -> Result<Exchange> {
    let challenge = exchange_challenge(pair, from)?;
    finish_negotiation(pair, from, challenge)
}

fn finish_negotiation(pair: &mut Pair, from: usize, challenge: Challenge) -> Result<Exchange> {
    let peers = pair.stores.each_ref().map(|s| s.local_node_id().to_owned());
    let to = 1 - from;
    let echo = due(&pair.stores[from])?;
    assert_ne!(challenge.hello, echo);
    assert!(
        pair.stores[from]
            .confirm_repair_request(&peers[to], &echo, &challenge.response)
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
        hello: challenge.hello,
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

#[tokio::test]
async fn restored_writer_detects_fork_inside_unconfirmed_batch() -> Result<()> {
    let mut p = Pair::new().await;
    let reader = p.stores[1].local_node_id().to_owned();
    let group = p.group();
    // Skip the retired prefix. Generate the shared checkpoint and both
    // branches through the real ordered send, receive and signing paths.
    for store in &p.stores {
        store
            .db
            .execute("UPDATE streams SET head=3980 WHERE group_id=?1", [&group])?;
    }
    let base = advance(&mut p)?;
    assert_eq!(base.sequence(), 3981);
    p.stores[0].transport_confirm(&group, false, Some(&base))?;
    snapshot(&p, 0)?;
    let previous = advance(&mut p)?;
    restore(&mut p, 0)?;
    let mut disputed = Vec::new();
    for _ in 0..16 {
        disputed.push(p.send(vec![])?["message_id"].as_str().unwrap().to_owned());
        p.stores[0].data_prepare(&group)?;
    }
    let fork = head(&p.stores[0], &group)?;
    assert_eq!(fork.0, 3997);
    assert_eq!(previous.sequence(), 3982);
    assert_eq!(head(&p.stores[1], &group)?, (3982, previous.digest()));
    let disputed_packet = p.stores[0].data_outgoing(&group, 3982)?.unwrap();
    assert_eq!(disputed_packet.group(), previous.group());
    assert_eq!(disputed_packet.sequence(), previous.sequence());
    assert_eq!(disputed_packet.previous(), base.digest());
    assert_ne!(disputed_packet.digest()?, previous.digest());
    let e = p.stores[0]
        .transport_confirm(&group, false, Some(&previous))
        .unwrap_err();
    assert!(e.to_string().contains("does not match committed stream"));
    assert!(p.stores[0].data_link_rollback(&reader)?.is_none());
    assert_eq!(
        p.stores[0].transport_confirm(&group, false, None)?,
        Some(base.clone())
    );
    assert_eq!(head(&p.stores[0], &group)?, fork);
    p.reopen(0);
    assert!(p.stores[0].has_data_link_rollback()?);
    assert!(p.stores[0].data_link_rollback(&reader)?.is_none());
    let challenge = exchange_challenge(&p, 0)?;
    p.reopen(0);
    let incident = p.stores[0].data_link_rollback(&reader)?.unwrap();
    assert_eq!((incident.local_head, incident.local_digest), fork);
    assert_eq!(incident.receipt, previous);
    assert!(p.stores[0].data_prepare(&group).is_err());
    assert_eq!(
        p.agent(
            0,
            AgentOp::MessageStatus {
                message_id: disputed[0].clone()
            }
        )?["state"],
        "indeterminate"
    );
    let fresh = p.send(vec![])?["message_id"].as_str().unwrap().to_owned();
    finish_negotiation(&mut p, 0, challenge)?;
    cutover(&mut p)?;
    p.pump();
    let inbox = p.agent(1, AgentOp::Inbox)?;
    let entries = inbox.as_array().unwrap();
    assert_eq!(entries.iter().filter(|m| m["id"] == fresh).count(), 1);
    assert!(
        entries
            .iter()
            .all(|m| !disputed.iter().any(|id| m["id"] == *id))
    );
    p.agent(
        1,
        AgentOp::Ack {
            message_id: fresh.clone(),
        },
    )?;
    p.pump();
    assert_eq!(
        p.agent(0, AgentOp::MessageStatus { message_id: fresh })?["recipient_acknowledged"],
        true
    );
    let confirmed: u64 = p.stores[0].db.query_row(
        "SELECT sequence FROM stream_confirmed WHERE group_id=?1",
        [&group],
        |r| r.get(0),
    )?;
    assert_eq!(confirmed, base.sequence());
    assert_eq!(head(&p.stores[0], &group)?, fork);
    Ok(())
}

#[tokio::test]
async fn disputed_position_needs_an_authenticated_base_and_a_valid_local_packet() -> Result<()> {
    let mut p = Pair::new().await;
    let reader = p.stores[1].local_node_id().to_owned();
    let group = p.group();
    let base = p.stores[1].transport_receipt(&group, false)?;
    p.stores[0].transport_confirm(&group, false, Some(&base))?;
    snapshot(&p, 0)?;
    let proof = advance(&mut p)?;
    for sql in [
        "DELETE FROM stream_confirmed WHERE group_id=?1",
        "UPDATE stream_confirmed SET receipt=X'00' WHERE group_id=?1",
        "UPDATE stream_outbox SET packet=X'00' WHERE group_id=?1 AND sequence>0",
    ] {
        restore(&mut p, 0)?;
        p.send(vec![])?;
        p.stores[0].data_prepare(&group)?;
        assert_eq!(head(&p.stores[0], &group)?.0, proof.sequence());
        assert!(p.stores[0].db.execute(sql, [&group])? > 0);
        assert!(
            p.stores[0]
                .transport_confirm(&group, false, Some(&proof))
                .is_err()
        );
        assert!(p.stores[0].data_link_rollback(&reader)?.is_none());
        assert!(p.stores[0].next_repair_request()?.is_none());
    }
    Ok(())
}

fn assert_unfenced(p: &Pair) -> Result<()> {
    for (i, store) in p.stores.iter().enumerate() {
        let peer = p.stores[1 - i].local_node_id();
        assert!(store.data_link_rollback(peer)?.is_none());
        assert!(selected(store)?.is_none());
        assert!(!store.db.prepare(
            "SELECT 1 FROM restore_application_fences UNION ALL SELECT 1 FROM restore_uncertain_messages
             UNION ALL SELECT 1 FROM link_repair_sessions WHERE echo IS NOT NULL"
        )?.exists([])?);
        assert_eq!(store.data_streams()?.len(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn fresh_reader_history_matching_the_batch_cannot_fence_even_after_repeated_conflicts()
-> Result<()> {
    for later in [false, true] {
        let mut p = Pair::new().await;
        let peers = p.stores.each_ref().map(|s| s.local_node_id().to_owned());
        let group = p.group();
        let base = p.stores[1].transport_receipt(&group, false)?;
        p.stores[0].transport_confirm(&group, false, Some(&base))?;
        let first = advance(&mut p)?;
        let wrong =
            p.stores[1]
                .identity
                .node
                .sign_stream_receipt(&group, first.sequence(), [7; 32])?;
        let current = if later { advance(&mut p)? } else { first };
        let packet = p.stores[0]
            .data_outgoing(&group, wrong.sequence())?
            .unwrap();
        let queued = p.send(vec![])?["message_id"].as_str().unwrap().to_owned();
        let writer = &p.stores[0];
        assert!(
            writer
                .transport_confirm(&group, false, Some(&wrong))
                .is_err()
        );
        let hello = due(writer)?;
        let response = p.stores[1].accept_repair_request(&peers[0], &hello)?;
        assert!(
            writer
                .transport_confirm(&group, false, Some(&wrong))
                .is_err()
        );
        writer
            .db
            .execute("UPDATE link_repair_schedule SET due=0", [])?;
        assert_eq!(due(writer)?, hello);
        assert!(
            writer
                .confirm_repair_request(&peers[1], &hello, &response)
                .is_err()
        );
        assert_unfenced(&p)?;
        assert_eq!(writer.transport_confirm(&group, false, None)?, Some(base));
        assert_eq!(
            writer.data_outgoing(&group, wrong.sequence())?,
            Some(packet)
        );
        writer.transport_confirm(&group, false, Some(&current))?;
        assert!(!writer.has_data_link_rollback()?);
        assert!(
            writer
                .confirm_repair_request(&peers[1], &hello, &response)
                .is_err()
        );
        assert_unfenced(&p)?;
        p.pump();
        let inbox = p.agent(1, AgentOp::Inbox)?;
        assert_eq!(
            inbox
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["id"] == queued)
                .count(),
            1
        );
    }
    Ok(())
}

#[tokio::test]
async fn fork_probe_requires_a_current_bound_challenge_and_an_atomic_fence() -> Result<()> {
    let mut p = Pair::new().await;
    let peers = p.stores.each_ref().map(|s| s.local_node_id().to_owned());
    let group = p.group();
    let base = p.stores[1].transport_receipt(&group, false)?;
    p.stores[0].transport_confirm(&group, false, Some(&base))?;
    snapshot(&p, 0)?;
    let proof = advance(&mut p)?;
    let later = advance(&mut p)?;
    restore(&mut p, 0)?;
    for _ in 0..2 {
        p.send(vec![])?;
        p.stores[0].data_prepare(&group)?;
    }
    assert_eq!(head(&p.stores[0], &group)?.0, later.sequence());
    assert!(
        p.stores[0]
            .transport_confirm(&group, false, Some(&proof))
            .is_err()
    );
    let old = due(&p.stores[0])?;
    let stale = p.stores[1].accept_repair_request(&peers[0], &old)?;
    // The same claim can outlive an append to the writer's unconfirmed tail.
    p.send(vec![])?;
    p.stores[0].data_prepare(&group)?;
    let writer = &p.stores[0];
    assert!(!writer.has_data_link_rollback()?);
    assert!(
        writer
            .confirm_repair_request(&peers[1], &old, &stale)
            .is_err()
    );
    assert!(
        writer
            .transport_confirm(&group, false, Some(&proof))
            .is_err()
    );
    writer
        .db
        .execute("UPDATE link_repair_schedule SET due=0", [])?;
    let expired = due(writer)?;
    assert_ne!(expired, old);
    let response = p.stores[1].accept_repair_request(&peers[0], &expired)?;
    writer
        .db
        .execute("UPDATE link_repair_probes SET expires=0", [])?;
    assert!(!writer.has_data_link_rollback()?);
    assert!(
        writer
            .confirm_repair_request(&peers[1], &expired, &response)
            .is_err()
    );
    assert!(
        writer
            .transport_confirm(&group, false, Some(&proof))
            .is_err()
    );
    writer
        .db
        .execute("UPDATE link_repair_schedule SET due=0", [])?;
    let hello = due(writer)?;
    assert_ne!(hello, expired);
    assert!(
        writer
            .confirm_repair_request(&peers[1], &hello, &response)
            .is_err()
    );
    let response = p.stores[1].accept_repair_request(&peers[0], &hello)?;
    for (table, column, condition) in [
        ("network_links", "incoming", "outgoing=?1"),
        ("streams", "head_hash", "group_id=?1"),
        ("stream_confirmed", "receipt", "group_id=?1"),
        (
            "stream_outbox",
            "packet",
            "group_id=?1 AND sequence=(SELECT head-1 FROM streams WHERE group_id=?1)",
        ),
    ] {
        let original: Vec<u8> = writer.db.query_row(
            &format!("SELECT {column} FROM {table} WHERE {condition}"),
            [&group],
            |row| row.get(0),
        )?;
        let update = format!("UPDATE {table} SET {column}=?2 WHERE {condition}");
        assert_eq!(writer.db.execute(&update, params![group, [0u8; 32]])?, 1);
        assert!(
            writer
                .confirm_repair_request(&peers[1], &hello, &response)
                .is_err()
        );
        writer.db.execute(&update, params![group, original])?;
        assert_unfenced(&p)?;
    }
    writer.db.execute_batch(
        "CREATE TRIGGER abort_echo BEFORE UPDATE OF echo ON link_repair_sessions
         WHEN NEW.echo IS NOT NULL BEGIN SELECT RAISE(ABORT, 'lost echo'); END;",
    )?;
    assert!(
        writer
            .confirm_repair_request(&peers[1], &hello, &response)
            .unwrap_err()
            .to_string()
            .contains("lost echo")
    );
    assert_unfenced(&p)?;
    writer.db.execute_batch("DROP TRIGGER abort_echo")?;
    writer.confirm_repair_request(&peers[1], &hello, &response)?;
    let incident = writer.data_link_rollback(&peers[1])?.unwrap();
    assert_eq!(incident.receipt, proof);
    assert_eq!(
        (incident.local_head, incident.local_digest),
        head(writer, &group)?
    );
    Ok(())
}

#[tokio::test]
async fn migrated_again_with_prior_repair_and_hint_only_watch_catches_up() -> Result<()> {
    use std::sync::{Arc, Mutex};
    let mut p = Pair::new().await;
    snapshot(&p, 0)?;
    let old = p.group();
    let ahead = advance(&mut p)?;
    restore(&mut p, 0)?;
    assert!(
        p.stores[0]
            .transport_confirm(&old, false, Some(&ahead))
            .is_err()
    );
    negotiate(&mut p, 0)?;
    cutover(&mut p)?;
    advance(&mut p)?;
    let generation = selected(&p.stores[0])?;
    std::fs::remove_file(p.homes[0].path().join("backup"))?;
    capture(&p, 0)?;
    // The healthy node learns something new in the gap. Advancing both
    // directions makes the restored database lag on both streams.
    p.agent(
        1,
        AgentOp::Rename {
            name: "after-backup".into(),
            expected_generation: 1,
        },
    )?;
    let groups = installed(&p.stores[0])?;
    let ahead = advance(&mut p)?;
    p.stores[0].transport_confirm(&groups.0, false, Some(&ahead))?;
    restore(&mut p, 0)?;
    assert!(
        p.stores[0]
            .transport_confirm(&groups.0, false, Some(&ahead))
            .is_err()
    );
    assert_eq!(
        p.stores[0].synchronization_status()?["link_repairs"][0]["state"],
        "waiting_for_channel"
    );
    assert_eq!(
        p.stores[0].synchronization_status()?["recovery"]["waiting_for_channel"],
        1
    );
    let nodes = p.owner(0, OwnerOp::Nodes)?;
    let peer = nodes
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["status"] != "local")
        .unwrap();
    assert_eq!(peer["repairing"], true);
    assert_eq!(peer["presence"]["reason"], "link_repair");
    let fresh = p.send(vec![])?["message_id"].clone();
    p.reopen(0);
    let stores = p.stores.map(|s| Arc::new(Mutex::new(s)));
    tokio::time::timeout(
        std::time::Duration::from_secs(65),
        crate::sync::exercise_repair_watch(&stores),
    )
    .await??;
    tokio::task::yield_now().await;
    p.stores = stores.map(|s| {
        Arc::into_inner(s)
            .expect("watch released store")
            .into_inner()
            .unwrap()
    });
    assert_ne!(selected(&p.stores[0])?, generation);
    assert_eq!(selected(&p.stores[0])?, selected(&p.stores[1])?);
    for s in &p.stores {
        assert_eq!(
            s.synchronization_status()?["link_repairs"][0]["state"],
            "rebuilding"
        );
        assert_eq!(s.synchronization_status()?["recovery"]["rebuilding"], 1);
    }
    cutover(&mut p)?;
    for s in &p.stores {
        let status = s.synchronization_status()?;
        assert_eq!(status["link_repairs"], json!([]));
        assert_eq!(status["recovery"]["checking_directories"], 1);
    }
    let replacement = installed(&p.stores[0])?;
    assert_ne!(replacement.0, groups.0);
    assert_ne!(replacement.1, groups.1);
    p.pump();
    let peer = p.agent(
        0,
        AgentOp::Resolve {
            name: "after-backup".into(),
            node: None,
            provider: None,
        },
    )?;
    assert_eq!(peer["selected"]["id"], p.agents[1]);
    directory_push_tests::negotiate(&mut p);
    for _ in 0..3 {
        for store in &mut p.stores {
            store.directory_tick()?;
        }
        p.pump();
    }
    for store in &p.stores {
        assert_eq!(store.synchronization_status()?["recovery"], Value::Null);
    }
    let inbox = p.agent(1, AgentOp::Inbox)?;
    assert_eq!(
        inbox
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["id"] == fresh)
            .count(),
        1
    );
    Ok(())
}
