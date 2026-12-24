use super::*;
use gent_protocol::directory::MessageVolume;

#[tokio::test]
async fn a_wake_only_chat_reports_zero_even_to_a_third_party_viewer() -> Result<()> {
    let mut p = Pair::new().await;
    let store = &p.stores[0];
    let s = store.network_session(&store.db, store.identity.state(&store.db)?);
    s.record_gent_message(&p.agents[0], s.timestamp)?;
    super::directory_push_tests::negotiate(&mut p);
    for i in 0..2 {
        let rows = p.owner(i, OwnerOp::Agents)?;
        let target = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == p.agents[0])
            .unwrap();
        assert_eq!(target["has_gent_messages"], true);
        assert_eq!(
            target["gent_volume"],
            serde_json::to_value(MessageVolume::default())?
        );
    }
    Ok(())
}

#[tokio::test]
async fn volume_windows_are_rolling_and_old_seconds_collapse_into_lifetime() -> Result<()> {
    let pair = Pair::new().await;
    let store = &pair.stores[0];
    let id = &pair.agents[0];
    let mut s = store.network_session(&store.db, store.identity.state(&store.db)?);
    let now = s.timestamp;
    const DAY: i64 = 86400;
    for age in [
        0,
        0,
        DAY - 1,
        DAY,
        7 * DAY - 1,
        7 * DAY,
        30 * DAY - 1,
        30 * DAY,
    ] {
        s.count_message(id, now - age)?;
    }
    assert_eq!(
        s.local_volume(id)?,
        Some(MessageVolume {
            latest: now,
            day: 3,
            week: 5,
            month: 7,
            total: 8
        })
    );
    s.timestamp += DAY;
    s.advance_volume()?;
    assert_eq!(
        s.local_volume(id)?,
        Some(MessageVolume {
            latest: now,
            day: 0,
            week: 4,
            month: 6,
            total: 8
        })
    );
    s.timestamp += 30 * DAY;
    s.advance_volume()?;
    assert_eq!(
        s.local_volume(id)?,
        Some(MessageVolume {
            latest: now,
            day: 0,
            week: 0,
            month: 0,
            total: 8
        })
    );
    assert_eq!(
        store.db.query_row(
            "SELECT count(*) FROM chat_volume WHERE agent=?1",
            [id],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn volume_counts_both_directions_once_and_replicates_with_no_native_activity() -> Result<()> {
    let mut p = Pair::new().await;
    let init = p.send(vec![])?;
    p.pump();
    let reply = AgentOp::Reply {
        request_id: Uuid::now_v7().to_string(),
        message_id: init["message_id"].as_str().unwrap().to_owned(),
        text: "Reply".into(),
        files: vec![],
        file_ids: vec![],
    };
    p.agent(1, reply.clone())?;
    assert_eq!(p.agent(1, reply)?["duplicate"], true);
    p.pump();
    super::directory_push_tests::negotiate(&mut p);
    for i in 0..2 {
        let rows = p.owner(i, OwnerOp::Agents)?;
        for id in &p.agents {
            let chat = rows
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == *id)
                .unwrap();
            for key in ["day", "week", "month", "total"] {
                assert_eq!(chat["gent_volume"][key], 2, "{i} {id} {key}");
            }
        }
        let rows = p.agent(i, AgentOp::Agents)?;
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .all(|r| r.get("gent_volume").is_none())
        );
    }
    let store = &p.stores[0];
    let s = store.network_session(&store.db, store.identity.state(&store.db)?);
    let peer = s.get_agent(&p.agents[1])?;
    let old = s.chat_volume(&peer)?.unwrap();
    let aged = MessageVolume { day: 0, ..old };
    s.accept_volume(&peer.id, aged)?;
    s.accept_volume(&peer.id, old)?;
    assert_eq!(s.chat_volume(&peer)?, Some(aged));
    // A pre-upgrade store retains one old outbound counter in addition to
    // its two messages. Reopening must not count retained sends twice.
    store.db.execute_batch(
        "DROP TABLE chat_volume; DROP TABLE remote_volume;
        UPDATE usage_senders SET messages=messages+1;",
    )?;
    p.reopen(0);
    p.reopen(0);
    let rows = p.owner(0, OwnerOp::Agents)?;
    let local = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == p.agents[0])
        .unwrap();
    assert_eq!(local["gent_volume"]["day"], 2);
    assert_eq!(local["gent_volume"]["total"], 3);
    Ok(())
}
