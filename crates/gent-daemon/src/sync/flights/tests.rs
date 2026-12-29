use super::*;

/// The paired-store fixture just committed a message. Its normal RPC wake
/// must get through four parked transfers and a pending idle sweep.
pub(crate) async fn exercise_busy_delivery(
    store: SharedStore,
    stream: Stream,
    direct: Arc<direct::Direct>,
) {
    let (relay, server) = test_http::server(Vec::new()).await;
    server.await.unwrap();
    let (health, wakeup) = {
        let s = store.lock().unwrap();
        (s.sync_health.clone(), s.sync_wakeup.clone())
    };
    let new_turn = |selected| {
        Turn::new(
            selected,
            false,
            Arc::default(),
            store.clone(),
            relay.clone(),
            health.clone(),
            transfer::Peers {
                direct: Some(direct.clone()),
                wss: Default::default(),
            },
        )
    };
    let hints = schedule::Hints::default();
    let retries = BTreeMap::new();
    let mut schedule = schedule::Schedule::default();
    let mut flights = Flights::default();
    let mut streams = (0..80)
        .map(|id| Stream {
            group: vec![id],
            outgoing: false,
            configuration: false,
        })
        .collect::<Vec<_>>();
    for slow in &streams[..PARALLEL] {
        schedule.start(slow.group.clone());
        flights.running.spawn(std::future::pending());
    }
    streams.push(stream.clone());
    let mut turn =
        new_turn(schedule.select(&streams, &hints, &MailboxWork::default(), &retries, false));
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            flights.next(&mut turn, &mut schedule, &wakeup)
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(turn.reschedule(&mut schedule));

    let work = store
        .lock()
        .unwrap()
        .sync_pending_groups(std::slice::from_ref(&stream))
        .unwrap();
    assert!(work.ready.contains(&stream.group));
    let selected = schedule.select(&streams, &hints, &work, &retries, true);
    assert_eq!(selected.streams[0].group, stream.group);
    assert!(selected.peers.contains(&stream.group));
    let mut turn = new_turn(selected);
    let (group, route, _, result) = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(done) = flights.next(&mut turn, &mut schedule, &wakeup).await {
                break done;
            }
            assert!(turn.reschedule(&mut schedule));
            turn = new_turn(schedule.select(&streams, &hints, &work, &retries, true));
        }
    })
    .await
    .unwrap();
    assert_eq!(group, stream.group);
    assert!(matches!(route, TransferRoute::Peer));
    assert!(result.unwrap().is_some());
    assert_eq!(flights.running.len(), PARALLEL);
}

#[tokio::test(start_paused = true)]
async fn repeated_hints_defer_to_one_writer_and_keep_its_retry_deadline() {
    let stream = Stream {
        group: vec![1],
        outgoing: true,
        configuration: false,
    };
    let streams = std::slice::from_ref(&stream);
    let hints = schedule::Hints::default();
    let mut schedule = schedule::Schedule::default();
    let mut retries = BTreeMap::new();
    let work = MailboxWork {
        ready: BTreeSet::from([stream.group.clone()]),
        ..Default::default()
    };
    assert_eq!(
        schedule
            .select(streams, &hints, &work, &retries, true)
            .streams
            .len(),
        1
    );
    schedule.start(stream.group.clone());
    for _ in 0..3 {
        assert!(
            schedule
                .select(streams, &hints, &work, &retries, true)
                .streams
                .is_empty()
        );
        assert!(!schedule.has_ready(&retries));
    }
    assert!(schedule.finish(&stream.group));
    let delay = Duration::from_secs(1);
    retries.insert(
        stream.group.clone(),
        Retry {
            at: Instant::now() + delay,
            delay,
        },
    );
    assert!(!schedule.has_ready(&retries));
    assert!(
        schedule
            .select(streams, &hints, &work, &retries, true)
            .streams
            .is_empty()
    );
    tokio::time::advance(delay).await;
    assert_eq!(
        schedule
            .select(streams, &hints, &work, &retries, true)
            .streams
            .len(),
        1
    );
}
