use super::*;
use gent_protocol::wake::PromptFormat;

async fn register_quip(home: &Path, name: &str) -> String {
    let key = config::secret();
    agent(
        home,
        &key,
        AgentOp::Register {
            name: name.into(),
            provider: "quip".into(),
        },
    )
    .await;
    key
}

fn quip() -> WakeTarget {
    WakeTarget::Quip {
        session_id: Uuid::new_v4().to_string(),
    }
}

fn submission(message: &str, attempt: &str) -> AgentOp {
    AgentOp::WakeSubmitted {
        message_id: message.into(),
        attempt_id: attempt.into(),
        submission_id: message.into(),
    }
}

fn direct_read(message: &str, attempt: &str, target: &WakeTarget) -> AgentOp {
    AgentOp::WakeDirectRead {
        message_id: message.into(),
        attempt_id: attempt.into(),
        target: target.clone(),
    }
}

async fn tick(home: &Path, daemon: Daemon, key: &str, current: &Value) -> (Daemon, Value) {
    let due = current["next_run_at"].as_i64().unwrap();
    let daemon = daemon.restart_at(home, due).await;
    let job = wait_job(home, key, "digest", |job| {
        job["next_run_at"].as_i64().unwrap() > due
    })
    .await;
    (daemon, job)
}

async fn start(home: &Path, key: &str, prompt: &str) -> Value {
    agent(
        home,
        key,
        schedule("digest", prompt, Schedule::Interval { seconds: 60 }),
    )
    .await
}

#[tokio::test]
async fn durable_quip_receipts_resume_the_same_schedule_without_inbox_or_ack() {
    let dir = home();
    let home = dir.path();
    let daemon = Daemon::start(home);
    let a = register_quip(home, "first").await;
    let b = register_quip(home, "second").await;
    let target = quip();
    let initial = start(home, &a, "Run the report.").await;
    let second = start(home, &b, "Other session.").await;
    let due = second["next_run_at"].as_i64().unwrap();
    let daemon = daemon.restart_at(home, due).await;
    let mut current = wait_job(home, &a, "digest", |job| job["last_message_id"].is_string()).await;
    let untouched = wait_job(home, &b, "digest", |job| job["last_message_id"].is_string()).await;
    assert_ne!(initial["last_message_id"], current["last_message_id"]);
    let mut ids = Vec::new();
    let mut daemon = daemon;
    for _ in 0..3 {
        let id = current["last_message_id"].as_str().unwrap();
        assert!(!ids.iter().any(|previous| previous == id));
        ids.push(id.to_owned());
        let attempt = Uuid::new_v4().to_string();
        let claim = agent(
            home,
            &a,
            PromptFormat::ReplyExpectation.claim(id, &attempt, target.clone()),
        )
        .await;
        assert_eq!(claim["may_submit"], true);
        assert_eq!(claim["delivery"]["sender"]["provider"], "scheduler");
        assert_eq!(
            claim["delivery"]["message"]["text"],
            "Scheduled wake for your job digest.\n\nRun the report."
        );
        assert_eq!(claim["delivery"]["automatic_reply"], false);
        let read = agent(home, &a, direct_read(id, &attempt, &target)).await;
        assert_eq!(read["scheduled_wake"], true);
        assert_eq!(read["record"], claim["record"]);
        assert_eq!(read["delivery"], claim["delivery"]);
        let report = submission(id, &attempt);
        assert!(
            request(
                home,
                Request::Agent {
                    credential: b.clone(),
                    action: report.clone()
                }
            )
            .await
            .is_err()
        );
        let submitted = agent(home, &a, report.clone()).await;
        assert_eq!(submitted["inbox_seen_at"], Value::Null);
        assert_eq!(submitted["state"], "submitted");
        assert_eq!(
            agent(
                home,
                &a,
                AgentOp::WakeDirectPending {
                    target: target.clone()
                }
            )
            .await["pending"],
            json!([])
        );
        if ids.len() == 1 {
            // Simulate the journal left by a pre-fix daemon: the submission
            // was committed before the scheduler tracked durable receipts.
            let db = Connection::open(home.join("state.sqlite3")).unwrap();
            assert_eq!(
                db.execute("DELETE FROM quip_job_receipts WHERE message_id=?1", [id])
                    .unwrap(),
                1
            );
        }
        let (restarted, next) = tick(home, daemon, &a, &current).await;
        daemon = restarted;
        assert_ne!(
            next["last_message_id"], id,
            "a matching Quip receipt must release this occurrence"
        );
        assert_eq!(agent(home, &a, report).await, submitted);
        assert_eq!(
            agent(home, &b, AgentOp::WakeSchedules).await["jobs"][0]["last_message_id"],
            untouched["last_message_id"]
        );
        current = next;
    }
    assert_eq!(
        agent(home, &a, AgentOp::WakeDirectPending { target }).await["pending"],
        json!([])
    );
    // No model intake was needed. All four original messages remain readable.
    let inbox = agent(home, &a, AgentOp::Inbox).await;
    assert_eq!(inbox.as_array().unwrap().len(), 4);
    for id in ids {
        assert!(
            inbox
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == id && m["acknowledged"] == false)
        );
    }
    daemon.shutdown().await;
}

#[tokio::test]
async fn only_a_matching_direct_quip_receipt_can_replace_unseen_mail() {
    for case in [
        "uncertain",
        "wrong_id",
        "codex",
        "indirect",
        "inbox_reference",
        "different_provider",
    ] {
        let dir = home();
        let home = dir.path();
        let daemon = Daemon::start(home);
        let key = if case == "different_provider" {
            register(home, "codex").await
        } else {
            register_quip(home, "quip").await
        };
        let prompt = if case == "inbox_reference" {
            "needs\0lookup"
        } else {
            "Report."
        };
        let saved = start(home, &key, prompt).await;
        let (daemon, first) = tick(home, daemon, &key, &saved).await;
        let id = first["last_message_id"].as_str().unwrap();
        let attempt = Uuid::new_v4().to_string();
        let target = if case == "codex" {
            WakeTarget::Codex {
                thread_id: Uuid::new_v4().to_string(),
            }
        } else {
            quip()
        };
        let op = if case == "indirect" {
            AgentOp::WakeClaim {
                message_id: id.into(),
                attempt_id: attempt.clone(),
                target: target.clone(),
            }
        } else {
            PromptFormat::ReplyExpectation.claim(id, &attempt, target.clone())
        };
        assert_eq!(agent(home, &key, op).await["may_submit"], true);
        if case != "indirect" {
            let read = agent(home, &key, direct_read(id, &attempt, &target)).await;
            assert_eq!(read["eligible"], true);
            assert_eq!(
                read["scheduled_wake"] == true,
                matches!(case, "wrong_id" | "uncertain"),
                "{case}"
            );
        }
        let report = submission(id, &attempt);
        if case == "wrong_id" {
            agent(
                home,
                &key,
                AgentOp::WakeSubmitted {
                    message_id: id.into(),
                    attempt_id: attempt.clone(),
                    submission_id: Uuid::new_v4().to_string(),
                },
            )
            .await;
        } else if case != "uncertain" {
            agent(home, &key, report.clone()).await;
        }
        let (daemon, skipped) = tick(home, daemon, &key, &first).await;
        assert_eq!(skipped["last_message_id"], id, "{case}");
        if case == "uncertain" {
            agent(home, &key, report).await;
            let (daemon, next) = tick(home, daemon, &key, &skipped).await;
            assert_ne!(next["last_message_id"], id);
            daemon.shutdown().await;
        } else {
            daemon.shutdown().await;
        }
    }
}

#[tokio::test]
async fn ordinary_quip_mail_cannot_release_a_schedule_even_with_the_same_text() {
    let dir = home();
    let home = dir.path();
    let daemon = Daemon::start(home);
    let key = register_quip(home, "recipient").await;
    let sender = register_quip(home, "Gent Scheduler").await;
    let recipient = agent(home, &key, AgentOp::WakePending).await["agent"]
        .as_str()
        .unwrap()
        .to_owned();
    // Use an ordinary message while the request clock still admits new IDs.
    let mail = agent(
        home,
        &sender,
        AgentOp::Send {
            recipient,
            request_id: Uuid::now_v7().to_string(),
            text: "Scheduled wake for your job digest.\n\nReport.".into(),
            files: vec![],
            file_ids: vec![],
        },
    )
    .await;
    let saved = start(home, &key, "Report.").await;
    let (daemon, first) = tick(home, daemon, &key, &saved).await;
    let message = mail["message_id"].as_str().unwrap();
    let target = quip();
    let attempt = Uuid::new_v4().to_string();
    let claim = PromptFormat::ReplyExpectation.claim(message, &attempt, target.clone());
    agent(home, &key, claim).await;
    let read = agent(home, &key, direct_read(message, &attempt, &target)).await;
    assert_eq!(read["eligible"], true);
    assert!(read.get("scheduled_wake").is_none());
    let record = agent(home, &key, submission(message, &attempt)).await;
    let (daemon, skipped) = tick(home, daemon, &key, &first).await;
    assert_eq!(first["last_message_id"], skipped["last_message_id"]);
    let pending = agent(home, &key, AgentOp::WakeDirectPending { target }).await;
    assert_eq!(
        pending["pending"],
        json!([{"record":record,"automatic_reply":false}])
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn quip_one_shot_stays_submitted_without_implying_intake_or_rearming() {
    let dir = home();
    let home = dir.path();
    let daemon = Daemon::start(home);
    let key = register_quip(home, "one-shot").await;
    let at = now() + 60;
    let once = one_off("check", at, "Check once.", wake_schedule::Action::WakeChat);
    agent(home, &key, once.clone()).await;
    let daemon = daemon.restart_at(home, at).await;
    let fired = wait_job(home, &key, "check", |j| j["last_message_id"].is_string()).await;
    assert!(fired["next_run_at"].is_null());
    let id = fired["last_message_id"].as_str().unwrap();
    let target = quip();
    let attempt = Uuid::new_v4().to_string();
    let claim = PromptFormat::ReplyExpectation.claim(id, &attempt, target.clone());
    agent(home, &key, claim).await;
    let read = direct_read(id, &attempt, &target);
    assert_eq!(
        agent(home, &key, read.clone()).await["scheduled_wake"],
        true
    );
    let receipt = agent(home, &key, submission(id, &attempt)).await;
    let submitted = agent(home, &key, read).await;
    assert_eq!(submitted["eligible"], false);
    assert!(submitted.get("scheduled_wake").is_none());
    let daemon = daemon.restart_at(home, at + 60).await;
    assert_eq!(agent(home, &key, once).await, fired);
    let visible = run_rpc(
        home,
        OwnerOp::WakeShow {
            message_id: id.into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(visible, receipt);
    assert_eq!(visible["state"], "submitted");
    assert_eq!(visible["inbox_seen_at"], Value::Null);
    assert_eq!(visible["direct"]["finished"], false);
    assert_eq!(
        agent(home, &key, AgentOp::WakeDirectPending { target }).await["pending"],
        json!([])
    );
    // Even unobserved scheduled mail loses its provenance when history retires it.
    let daemon = daemon.restart_at(home, at + 9 * 86400).await;
    run_rpc(home, OwnerOp::HistoryClean { dry_run: false })
        .await
        .unwrap();
    daemon.shutdown().await;
    let db = Connection::open(home.join("state.sqlite3")).unwrap();
    assert!(
        !db.prepare(
            "SELECT 1 FROM messages WHERE id=?1
             UNION ALL SELECT 1 FROM quip_scheduled_wakes WHERE message_id=?1",
        )
        .unwrap()
        .exists([id])
        .unwrap()
    );
}

#[tokio::test]
async fn scheduled_hint_follows_the_queued_message_across_edits_and_restart() {
    let dir = home();
    let home = dir.path();
    let daemon = Daemon::start(home);
    let key = register_quip(home, "scheduled").await;
    let saved = start(home, &key, "Original.").await;
    let (daemon, fired) = tick(home, daemon, &key, &saved).await;
    let id = fired["last_message_id"].as_str().unwrap();
    let target = quip();
    let attempt = Uuid::new_v4().to_string();
    let claim = PromptFormat::ReplyExpectation.claim(id, &attempt, target.clone());
    let original = agent(home, &key, claim).await;
    assert!(start(home, &key, "Edited.").await["last_message_id"].is_null());
    agent(
        home,
        &key,
        AgentOp::WakeUnschedule {
            name: "digest".into(),
        },
    )
    .await;
    daemon.shutdown().await;

    let daemon = Daemon::start(home);
    for wrong in [
        direct_read(id, &attempt, &quip()),
        direct_read(id, &Uuid::new_v4().to_string(), &target),
    ] {
        assert!(
            request(
                home,
                Request::Agent {
                    credential: key.clone(),
                    action: wrong
                }
            )
            .await
            .is_err()
        );
    }
    let read = direct_read(id, &attempt, &target);
    let recovered = agent(home, &key, read.clone()).await;
    assert_eq!(recovered["scheduled_wake"], true);
    assert_eq!(recovered["delivery"], original["delivery"]);
    assert_eq!(recovered["record"], original["record"]);
    daemon.shutdown().await;

    // Opening a pre-upgrade database must not infer provenance from the body
    // or the real scheduler's display name.
    let db = Connection::open(home.join("state.sqlite3")).unwrap();
    db.execute("DROP TABLE quip_scheduled_wakes", []).unwrap();
    drop(db);
    let daemon = Daemon::start(home);
    let legacy = agent(home, &key, read).await;
    assert!(legacy.get("scheduled_wake").is_none());
    assert_eq!(legacy["eligible"], true);
    assert_eq!(legacy["delivery"], original["delivery"]);
    daemon.shutdown().await;
}
