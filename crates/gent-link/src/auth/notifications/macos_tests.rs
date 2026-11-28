use super::*;
use crate::desktop::notification_delivery::channel;
use axum::{Json, Router, http::HeaderMap, routing::get};
use std::fs;

fn fixture_login(listener: &tokio::net::TcpListener, account: &str) -> Saved {
    Saved {
        version: 1,
        phase: Phase::Active,
        service: format!("http://{}/", listener.local_addr().unwrap()),
        token: credential("gent_s1").unwrap(),
        session: Some(ServiceSession {
            account_id: account.into(),
            github_subject: "1".into(),
            github_login: "fixture".into(),
            created_at: now().unwrap(),
            expires_at: now().unwrap() + 3600,
        }),
    }
}

#[tokio::test]
async fn macos_notification_cursor_requires_native_acceptance() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("node");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let login = fixture_login(&listener, "fixture");
    let session = source::directory(&home).unwrap().join("session.json");
    save(&session, Some(&login)).unwrap();
    let notice = Notice {
        id: uuid::Uuid::new_v4(),
        created_at: now().unwrap() as i64,
        event: Event::UpdateInstalled {
            node: uuid::Uuid::new_v4(),
            commit: "a".repeat(40),
        },
    };
    let notice_id = notice.id;
    let api = Router::new().route(
        "/v1/notifications",
        get(move |headers: HeaderMap| {
            let rows = match headers["x-gent-after"].to_str().unwrap() {
                "41" => json!([{"sequence":42, "notice":notice}]),
                "42" => json!([]),
                cursor => panic!("unexpected cursor {cursor}"),
            };
            async { Json(rows) }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let (cursor, _) = cursor_paths(&home, &login).unwrap();
    Snapshot::read(&cursor).unwrap().write("41").unwrap();
    let (gui, mut deliveries) = channel();
    let (_, disconnected) = tokio::join!(
        async {
            let message = deliveries.next().await;
            assert_eq!(message["notification"]["id"], notice_id.to_string());
            drop(deliveries); // App quit between submission and acknowledgment.
        },
        collect(&home, &login, &gui)
    );
    assert!(disconnected.is_err());
    assert_eq!(fs::read_to_string(&cursor).unwrap(), "41");

    let (gui, mut deliveries) = channel();
    let mut previous = uuid::Uuid::nil().to_string();
    for accepted in [false, true] {
        let (_, collected) = tokio::join!(
            async {
                let message = deliveries.next().await;
                let banner = &message["notification"];
                assert_eq!(banner["id"], notice_id.to_string());
                assert_eq!(banner["title"], "Gent updated");
                let attempt = banner["attempt"].as_str().unwrap();
                assert_ne!(attempt, previous);
                assert!(!deliveries.receive("refresh"));
                let reply = |attempt: &str, accepted| {
                    json!({"op":"notification_result","attempt":attempt,"accepted":accepted})
                        .to_string()
                };
                assert!(deliveries.receive(&reply(&previous, !accepted)));
                assert!(deliveries.receive(&reply(attempt, accepted)));
                previous = attempt.to_owned();
            },
            collect(&home, &login, &gui)
        );
        assert_eq!(collected.is_ok(), accepted);
        assert_eq!(
            fs::read_to_string(&cursor).unwrap(),
            if accepted { "42" } else { "41" }
        );
        if !accepted {
            save(&session, None).unwrap();
            collect(&home, &login, &gui).await.unwrap();
            assert_eq!(fs::read_to_string(&cursor).unwrap(), "41");
            save(&session, Some(&login)).unwrap();
        }
    }
    drop(deliveries);
    collect(&home, &login, &gui).await.unwrap(); // Reconnect at 42 requires no GUI delivery.
    server.abort();
}

// Close this GUI after its first acknowledgment. Any second banner from this drain
// will fail delivery, and a missing first banner will hit the test deadline.
async fn collect_one_banner(
    home: &Path,
    login: &Saved,
    accepted: bool,
    before_ack: impl FnOnce(&Value),
) -> Result<()> {
    let (gui, mut deliveries) = channel();
    let respond = async move {
        let message = deliveries.next().await;
        let banner = &message["notification"];
        before_ack(banner);
        let ack =
            json!({"op":"notification_result", "attempt":banner["attempt"], "accepted":accepted});
        assert!(deliveries.receive(&ack.to_string()));
    };
    let (_, result) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(respond, collect(home, login, &gui))
    })
    .await
    .expect("expected one banner and a completed inbox drain");
    result
}

#[tokio::test]
async fn macos_catch_up_retries_one_summary_then_delivers_live_detail() {
    use std::sync::{Arc, Mutex};
    use uuid::Uuid;

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("node");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let login = fixture_login(&listener, "original");
    let replacement = fixture_login(&listener, "replacement");
    let session = source::directory(&home).unwrap().join("session.json");
    save(&session, Some(&login)).unwrap();
    let (cursor, _) = cursor_paths(&home, &login).unwrap();
    let (other_cursor, _) = cursor_paths(&home, &replacement).unwrap();
    Snapshot::read(&cursor).unwrap().write("41").unwrap();

    let node = Uuid::new_v4();
    let recovery = Event::GoalResumed {
        node,
        chat: Uuid::new_v4(),
        reason: Failure::Connection,
    };
    let update = Event::UpdateInstalled {
        node,
        commit: "b".repeat(40),
    };
    let row = |sequence: u64, event: Event| {
        let notice = Notice {
            id: Uuid::new_v4(),
            created_at: now().unwrap() as i64,
            event,
        };
        json!({"sequence":sequence,"notice":notice})
    };
    let last_supported = row(44, update.clone());
    let summary_id = last_supported["notice"]["id"].clone();
    let inbox = Arc::new(Mutex::new(vec![
        row(42, recovery.clone()),
        row(43, recovery),
        last_supported,
        json!({"sequence":45,"notice":{"id":Uuid::new_v4(),"event":{"kind":"future_notice"}}}),
    ]));
    let rows = inbox.clone();
    let api = Router::new().route(
        "/v1/notifications",
        get(move |headers: HeaderMap| {
            let after: u64 = headers["x-gent-after"].to_str().unwrap().parse().unwrap();
            let page: Vec<_> = rows
                .lock()
                .unwrap()
                .iter()
                .filter(|row| row["sequence"].as_u64().unwrap() > after)
                .cloned()
                .collect();
            async { Json(page) }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });

    let mut attempts = std::collections::HashSet::new();
    let mut check_summary = |banner: &Value| {
        assert_eq!(banner["id"], summary_id);
        assert_eq!(banner["title"], "Gent activity");
        assert_eq!(
            banner["body"],
            "2 Babysitter recoveries · 1 update installed"
        );
        assert!(attempts.insert(banner["attempt"].as_str().unwrap().parse::<Uuid>().unwrap()));
        assert_eq!(read_cursor(&cursor).unwrap(), 41);
    };
    assert!(
        collect_one_banner(&home, &login, false, &mut check_summary)
            .await
            .is_err()
    );
    assert_eq!(read_cursor(&cursor).unwrap(), 41);

    collect_one_banner(&home, &login, true, |banner| {
        check_summary(banner);
        save(&session, Some(&replacement)).unwrap();
    })
    .await
    .unwrap();
    assert_eq!(read_cursor(&cursor).unwrap(), 41);
    assert!(!other_cursor.exists());

    save(&session, Some(&login)).unwrap();
    collect_one_banner(&home, &login, true, check_summary)
        .await
        .unwrap();
    assert_eq!(read_cursor(&cursor).unwrap(), 45);
    let (gui, deliveries) = channel();
    drop(deliveries);
    collect(&home, &login, &gui).await.unwrap(); // Reconnecting at 45 emits nothing.

    let live = row(46, update);
    let live_id = live["notice"]["id"].clone();
    inbox.lock().unwrap().push(live);
    collect_one_banner(&home, &login, true, |banner| {
        assert_eq!(banner["id"], live_id);
        assert_eq!(banner["title"], "Gent updated");
        assert_eq!(banner["body"], format!("{node} updated to bbbbbbbbbbbb."));
    })
    .await
    .unwrap();
    assert_eq!(read_cursor(&cursor).unwrap(), 46);
    server.abort();
}
