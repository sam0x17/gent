//! Dashboard catch-up uses the normal presence proof and application streams.
use super::*;

fn publish(revision: u64, html: &str) -> AgentOp {
    AgentOp::DashboardPublish {
        expected_revision: revision,
        title: "Lab".into(),
        html: Some(html.into()),
        file_id: None,
        actions: None,
    }
}

fn watermark(store: &Store, peer: &str, agent: &str) -> Result<String> {
    Ok(store.db.query_row(
        "SELECT event FROM dashboard_sent WHERE peer=?1 AND agent=?2",
        params![peer, agent],
        |r| r.get(0),
    )?)
}

async fn repair_dashboard(upgrade_after_repair: bool) -> Result<()> {
    let mut pair = Pair::new().await;
    directory_push_tests::negotiate(&mut pair);
    let peers = pair.stores.each_ref().map(|s| s.local_node_id().to_owned());
    let publisher = pair.agents[0].clone();
    let group = pair.group();
    let backup = pair.homes[1].path().join("reader-before-publication");
    pair.agent(0, publish(0, "<p>first</p>"))?;
    pair.pump();
    config::write_private(&backup, &[])?;
    pair.stores[1]
        .db
        .execute("VACUUM INTO ?1", [backup.to_str().unwrap()])?;
    let html = "<p>second</p>";
    pair.agent(0, publish(1, html))?;
    pair.pump();
    let sent = watermark(&pair.stores[0], &peers[1], &publisher)?;
    let proof = pair.stores[1].transport_receipt(&group, false)?;
    pair.stores[0].transport_confirm(&group, false, Some(&proof))?;
    pair.stores[1].db = Connection::open_in_memory()?;
    std::fs::copy(backup, pair.homes[1].path().join("state.sqlite3"))?;
    pair.reopen(1);
    assert_eq!(
        pair.owner(1, OwnerOp::Dashboards { after: None })?["rows"][0]["revision"],
        1
    );
    assert!(
        pair.stores[1]
            .check_historical_reader_receipt(&group, &proof)
            .is_err()
    );
    assert!(pair.stores[1].data_link_rollback(&peers[0])?.is_some());
    for _ in 0..2 {
        let (_, request) = pair.stores[1]
            .next_repair_request()?
            .context("missing repair request")?;
        let response = pair.stores[0].accept_repair_request(&peers[1], &request)?;
        pair.stores[1].confirm_repair_request(&peers[0], &request, &response)?;
    }
    // Force the cutover itself to supply demand. No board mutation or
    // application packet can initiate the recovery after this point.
    pair.stores[0]
        .db
        .execute("DELETE FROM presence_requests", [])?;
    for _ in 0..8 {
        for store in &mut pair.stores {
            store.mesh_tick()?;
        }
        for (i, peer) in peers.iter().enumerate() {
            for packet in pair.stores[i].direct_mesh_outgoing()? {
                let receipt = pair.stores[1 - i].receive_direct_mesh(peer, &packet)?;
                pair.stores[i].direct_mesh_finished(&receipt)?;
            }
        }
        let outgoing = pair.group();
        if outgoing != group && pair.stores[1].data_next(&outgoing).is_ok() {
            break;
        }
    }
    let repaired = pair.group();
    assert_ne!(repaired, group);
    pair.stores[1].data_next(&repaired)?;
    let demand = |s: &Store| -> Result<bool> {
        Ok(s.db
            .prepare("SELECT 1 FROM presence_requests WHERE peer=?1")?
            .exists([&peers[1]])?)
    };
    if upgrade_after_repair {
        // b6a43fc installed this pair before dashboard generation cursors or
        // durable post-cutover presence demand existed.
        pair.stores[0].db.execute_batch(
            "ALTER TABLE dashboard_sent DROP COLUMN repair_group;
            DELETE FROM presence_requests;",
        )?;
    } else {
        assert!(demand(&pair.stores[0])?);
    }
    pair.reopen(0);
    assert!(demand(&pair.stores[0])?);
    assert_eq!(watermark(&pair.stores[0], &peers[1], &publisher)?, sent);
    pair.stores[0]
        .db
        .execute("UPDATE node_presence SET next_probe_at=0", [])?;
    assert!(pair.stores[0].presence_tick()?);
    pair.pump();
    let rows = pair.owner(1, OwnerOp::Dashboards { after: None })?;
    assert_eq!(rows["rows"][0]["revision"], 2);
    assert_eq!(rows["rows"][0]["board"]["html"], html);
    let replay = watermark(&pair.stores[0], &peers[1], &publisher)?;
    assert_ne!(replay, sent);
    pair.reopen(0);
    let s = &pair.stores[0];
    let tx = s.db.unchecked_transaction()?;
    let session = s.network_session(&tx, s.identity.state(&tx)?);
    session.confirm_wire_version(&peers[1], crate::messages::wire::CURRENT_CAPABILITY)?;
    tx.commit()?;
    assert_eq!(watermark(s, &peers[1], &publisher)?, replay);
    Ok(())
}

#[tokio::test]
async fn repaired_link_resends_dashboard_on_cutover_presence() -> Result<()> {
    repair_dashboard(false).await
}

#[tokio::test]
async fn b6a43fc_already_repaired_link_recovers_older_dashboard() -> Result<()> {
    repair_dashboard(true).await
}

#[tokio::test]
async fn repaired_dashboard_keeps_valid_pending_event_and_skips_unrelated_history() -> Result<()> {
    let mut pair = Pair::new().await;
    directory_push_tests::negotiate(&mut pair);
    let peer = pair.stores[1].local_node_id().to_owned();
    let publisher = pair.agents[0].clone();
    pair.agent(0, publish(0, "<p>queued</p>"))?;
    let s = &pair.stores[0];
    let initial = watermark(s, &peer, &publisher)?;
    // Exercise the dashboard cursor in isolation at the installed-pair boundary.
    s.db.execute("INSERT INTO link_repair_ancestry SELECT peer,randomblob(16),x'01',x'02',outgoing,x'03' FROM network_links",[])?;
    let confirm = |s: &Store| -> Result<()> {
        let tx = s.db.unchecked_transaction()?;
        s.network_session(&tx, s.identity.state(&tx)?)
            .confirm_wire_version(&peer, crate::messages::wire::CURRENT_CAPABILITY)?;
        tx.commit()?;
        Ok(())
    };
    confirm(s)?;
    assert!(
        s.db.prepare("SELECT 1 FROM dashboard_sent WHERE event=?1 AND repair_group IS NULL")?
            .exists([&initial])?
    );
    s.db.execute("UPDATE link_repair_ancestry SET successor_in=(SELECT incoming FROM network_links WHERE peer=?1)",[&peer])?;
    confirm(s)?;
    assert!(s.db.prepare("SELECT 1 FROM dashboard_sent s JOIN network_events e ON e.id=s.event
         JOIN network_links l ON l.peer=s.peer AND l.outgoing=s.repair_group WHERE s.event=?1 AND e.cancelled=0")?.exists([&initial])?);
    pair.pump();
    pair.reopen(0);
    confirm(&pair.stores[0])?;
    assert_eq!(watermark(&pair.stores[0], &peer, &publisher)?, initial);
    assert_eq!(
        pair.owner(1, OwnerOp::Dashboards { after: None })?["rows"][0]["board"]["html"],
        "<p>queued</p>"
    );
    Ok(())
}

#[tokio::test]
async fn legacy_dashboard_cursor_migrates_without_claiming_a_recipient_key() -> Result<()> {
    let mut pair = Pair::new().await;
    directory_push_tests::negotiate(&mut pair);
    pair.agent(0, publish(0, "<p>pending</p>"))?;
    let peer = pair.stores[1].local_node_id().to_owned();
    let event = watermark(&pair.stores[0], &peer, &pair.agents[0])?;
    // The old schema had neither a signed peer key nor a repair group. Its
    // pending event is durable, but it cannot be credited to a repaired peer.
    pair.stores[0].db.execute_batch("ALTER TABLE dashboard_sent DROP COLUMN repair_group;
        ALTER TABLE dashboard_sent DROP COLUMN peer_key;
        INSERT INTO link_repair_ancestry SELECT peer,randomblob(16),x'01',x'02',outgoing,incoming FROM network_links;
        DELETE FROM presence_requests;")?;
    pair.reopen(0);
    let s = &pair.stores[0];
    assert!(
        s.db.prepare("SELECT 1 FROM presence_requests WHERE peer=?1")?
            .exists([&peer])?
    );
    let tx = s.db.unchecked_transaction()?;
    s.network_session(&tx, s.identity.state(&tx)?)
        .confirm_wire_version(&peer, crate::messages::wire::CURRENT_CAPABILITY)?;
    tx.commit()?;
    assert!(s.db.prepare("SELECT 1 FROM dashboard_sent s JOIN network_events e ON s.event=e.id
        WHERE s.event=?1 AND s.peer_key IS NULL AND s.repair_group IS NULL AND e.announcement=1 AND e.retire_after IS NULL")?.exists([event])?);
    Ok(())
}
