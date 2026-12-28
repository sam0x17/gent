use super::*;
use gent_daemon::{DaemonLock, request, run_locked_until, store::now};
use gent_protocol::wake_schedule::Schedule;
use serde_json::json;
use std::{path::Path, time::Duration};
use tokio::{sync::oneshot, task::JoinHandle, time};

#[path = "schedules/quip.rs"]
mod quip;

struct Daemon {
    stop: oneshot::Sender<()>,
    task: JoinHandle<anyhow::Result<()>>,
}

impl Daemon {
    fn start(home: &Path) -> Self {
        let lock = DaemonLock::acquire(home).unwrap();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(run_locked_until(lock, async {
            let _ = stopped.await;
        }));
        Self { stop, task }
    }

    async fn shutdown(self) {
        self.stop.send(()).unwrap();
        time::timeout(Duration::from_secs(10), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    async fn restart_at(self, home: &Path, timestamp: i64) -> Self {
        self.shutdown().await;
        // Simulate elapsed downtime without modifying jobs, message rows, or retry state.
        let db = Connection::open(home.join("state.sqlite3")).unwrap();
        assert_eq!(
            db.execute(
                "UPDATE request_clock SET floor=MAX(floor,?1) WHERE singleton=1",
                [timestamp]
            )
            .unwrap(),
            1
        );
        Self::start(home)
    }
}

fn home() -> tempfile::TempDir {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    config::initialize(dir.path(), "wake-schedules").unwrap();
    dir
}

async fn agent(home: &Path, key: &str, action: AgentOp) -> Value {
    request(
        home,
        Request::Agent {
            credential: key.into(),
            action,
        },
    )
    .await
    .unwrap()
}

async fn register(home: &Path, name: &str) -> String {
    let key = config::secret();
    agent(
        home,
        &key,
        AgentOp::Register {
            name: name.into(),
            provider: "codex".into(),
        },
    )
    .await;
    key
}

fn schedule(name: &str, prompt: &str, schedule: Schedule) -> AgentOp {
    AgentOp::WakeSchedule {
        name: name.into(),
        prompt: prompt.into(),
        schedule,
        action: gent_protocol::wake_schedule::Action::WakeChat,
    }
}

async fn wait_job(home: &Path, key: &str, name: &str, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = time::Instant::now() + Duration::from_secs(10);
    loop {
        let listing = agent(home, key, AgentOp::WakeSchedules).await;
        let job = listing["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .unwrap();
        if ready(job) {
            return job.clone();
        }
        assert!(
            time::Instant::now() < deadline,
            "timed out waiting for job: {job}"
        );
        time::sleep(Duration::from_millis(40)).await;
    }
}

async fn assert_delivery(home: &Path, key: &str, job: &Value, prompt: &str) {
    let id = job["last_message_id"].as_str().unwrap();
    let pending = agent(home, key, AgentOp::WakePending).await;
    assert_eq!(pending["pending"].as_array().unwrap().len(), 1);
    assert_eq!(pending["pending"][0]["message_id"], id);
    let inbox = agent(home, key, AgentOp::Inbox).await;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], id);
    assert_eq!(inbox[0]["recipient"], pending["agent"]);
    let name = job["name"].as_str().unwrap();
    assert_eq!(job["prompt"], prompt);
    assert_eq!(
        inbox[0]["text"],
        format!("Scheduled wake for your job {name}.\n\n{prompt}")
    );
}

#[tokio::test]
async fn running_daemon_fires_interval_and_unschedules_only_the_callers_job() {
    let dir = home();
    let home = dir.path();
    let daemon = Daemon::start(home);
    let first = register(home, "first-chat").await;
    let second = register(home, "second-chat").await;
    let quiet = agent(
        home,
        &second,
        schedule(
            "review",
            "Second chat only",
            Schedule::Interval { seconds: 3600 },
        ),
    )
    .await;
    let prompt = "Review Δ.\n  Preserve this spacing.";
    let active = schedule("review", prompt, Schedule::Interval { seconds: 2 });
    agent(home, &first, active.clone()).await;
    let fired = wait_job(home, &first, "review", |job| {
        job["last_message_id"].is_string()
    })
    .await;
    let retried = agent(home, &first, active).await;
    assert_eq!(retried["last_message_id"], fired["last_message_id"]);
    assert_delivery(home, &first, &fired, prompt).await;
    let cancel = AgentOp::WakeUnschedule {
        name: "review".into(),
    };
    for removed in [true, false] {
        assert_eq!(
            agent(home, &first, cancel.clone()).await,
            json!({"name":"review", "removed":removed})
        );
    }
    assert_eq!(
        agent(home, &first, AgentOp::WakeSchedules).await,
        json!({"jobs":[]})
    );
    assert_eq!(
        agent(home, &second, AgentOp::WakeSchedules).await,
        json!({"jobs":[quiet]})
    );
    assert_eq!(agent(home, &second, AgentOp::Inbox).await, json!([]));
    daemon.shutdown().await;
}

#[tokio::test]
async fn overdue_interval_coalesces_across_restarts_then_resumes_after_ack() {
    let dir = home();
    let home = dir.path();
    let daemon = Daemon::start(home);
    let key = register(home, "interval-chat").await;
    let prompt = "Read the overnight report.";
    let op = schedule("digest", prompt, Schedule::Interval { seconds: 60 });
    let created = agent(home, &key, op.clone()).await;
    let due = created["next_run_at"].as_i64().unwrap();
    let late = due + 10 * 60 + 1;
    let daemon = daemon.restart_at(home, late).await;
    let first = wait_job(home, &key, "digest", |job| {
        job["last_message_id"].is_string()
    })
    .await;
    let next = first["next_run_at"].as_i64().unwrap();
    assert!(next > late && next <= late + 60);
    assert_eq!(agent(home, &key, op).await, first);
    // Leave the first wake unobserved through another missed occurrence.
    let daemon = daemon.restart_at(home, next).await;
    let skipped = wait_job(home, &key, "digest", |job| {
        job["next_run_at"].as_i64().unwrap() > next
    })
    .await;
    assert_eq!(skipped["last_message_id"], first["last_message_id"]);
    assert_delivery(home, &key, &skipped, prompt).await;
    agent(
        home,
        &key,
        AgentOp::Ack {
            message_id: first["last_message_id"].as_str().unwrap().into(),
        },
    )
    .await;
    let daemon = daemon
        .restart_at(home, skipped["next_run_at"].as_i64().unwrap())
        .await;
    let second = wait_job(home, &key, "digest", |job| {
        job["last_message_id"] != first["last_message_id"]
    })
    .await;
    assert_delivery(home, &key, &second, prompt).await;
    daemon.shutdown().await;
}

#[tokio::test]
async fn denied_one_off_survives_restart_and_retries_once_after_policy_restoration() {
    let dir = home();
    let home = dir.path();
    let daemon = Daemon::start(home);
    let key = register(home, "one-off-chat").await;
    let owner_key = config::read_private(&home.join("owner.key")).unwrap();
    let policy = |policy| Request::Owner {
        credential: owner_key.clone(),
        action: OwnerOp::SetPolicy { policy },
    };
    let due = now() + 300;
    let at = chrono::DateTime::from_timestamp_secs(due)
        .unwrap()
        .to_rfc3339();
    let once = Schedule::Once { at };
    let prompt = "Line one.\nLine two with punctuation: ✓";
    let op = schedule("once", prompt, once.clone());
    let created = agent(home, &key, op.clone()).await;
    assert_eq!(
        created,
        json!({"name":"once","prompt":prompt,"schedule":once,"action":{"kind":"wake_chat"},
            "last_run":null,"next_run_at":due,"last_message_id":null,"retry_at":null})
    );
    request(home, policy(Policy::default())).await.unwrap();
    let daemon = daemon.restart_at(home, due).await;
    let blocked = wait_job(home, &key, "once", |job| job["retry_at"].is_i64()).await;
    let retry = blocked["retry_at"].as_i64().unwrap();
    assert!(retry > due);
    assert_eq!(blocked["next_run_at"], due);
    assert!(blocked["last_message_id"].is_null());
    request(home, policy(Policy::cluster_default()))
        .await
        .unwrap();
    assert_eq!(agent(home, &key, AgentOp::Inbox).await, json!([]));
    assert_eq!(agent(home, &key, op.clone()).await, blocked);
    let daemon = daemon.restart_at(home, retry).await;
    let sent = wait_job(home, &key, "once", |job| job["last_message_id"].is_string()).await;
    assert!(sent["next_run_at"].is_null() && sent["retry_at"].is_null());
    assert_delivery(home, &key, &sent, prompt).await;
    let daemon = daemon.restart_at(home, retry + 120).await;
    assert_eq!(agent(home, &key, op).await, sent);
    assert_delivery(home, &key, &sent, prompt).await;
    daemon.shutdown().await;
}

#[tokio::test]
async fn reboot_job_fires_once_per_daemon_start_until_cancelled() {
    let dir = home();
    let home = dir.path();
    let mut daemon = Daemon::start(home);
    let key = register(home, "startup-chat").await;
    let prompt = "Read the startup checklist.";
    let op = schedule(
        "startup",
        prompt,
        Schedule::Cron {
            expression: "@reboot".into(),
            timezone: "UTC".into(),
        },
    );
    let created = agent(home, &key, op.clone()).await;
    assert!(created["next_run_at"].is_null() && created["last_message_id"].is_null());
    assert_eq!(agent(home, &key, AgentOp::Inbox).await, json!([]));

    let mut previous = Value::Null;
    for _ in 0..2 {
        daemon.shutdown().await;
        daemon = Daemon::start(home);
        let fired = wait_job(home, &key, "startup", |job| {
            job["last_message_id"].is_string() && job["last_message_id"] != previous
        })
        .await;
        assert!(fired["next_run_at"].is_null() && fired["retry_at"].is_null());
        assert_delivery(home, &key, &fired, prompt).await;
        previous = fired["last_message_id"].clone();
        agent(
            home,
            &key,
            AgentOp::Ack {
                message_id: previous.as_str().unwrap().into(),
            },
        )
        .await;
        assert_eq!(agent(home, &key, op.clone()).await, fired);
        assert_eq!(agent(home, &key, AgentOp::Inbox).await, json!([]));
    }
    assert_eq!(
        agent(
            home,
            &key,
            AgentOp::WakeUnschedule {
                name: "startup".into()
            }
        )
        .await,
        json!({"name":"startup","removed":true})
    );
    daemon.shutdown().await;
    let daemon = Daemon::start(home);
    assert_eq!(
        agent(home, &key, AgentOp::WakeSchedules).await,
        json!({"jobs":[]})
    );
    assert_eq!(
        agent(home, &key, AgentOp::WakePending).await["pending"],
        json!([])
    );
    assert_eq!(agent(home, &key, AgentOp::Inbox).await, json!([]));
    daemon.shutdown().await;
}

#[tokio::test]
async fn child_launch_claims_remain_bound_to_one_job_occurrence_across_restart() {
    use gent_protocol::wake_schedule::Action;
    let root = home();
    let home = root.path();
    let daemon = Daemon::start(home);
    let key = register(home, "launch-owner").await;
    let identity = agent(home, &key, AgentOp::Identity).await;
    let owner_key = config::read_private(&home.join("owner.key")).unwrap();
    let owner = |action| {
        request(
            home,
            Request::Owner {
                credential: owner_key.clone(),
                action,
            },
        )
    };
    let op = AgentOp::WakeSchedule {
        name: "snapshot".into(),
        prompt: "Review today's build".into(),
        action: Action::NewChat {
            context: "Only check project Delta.".into(),
        },
        schedule: Schedule::Interval { seconds: 60 },
    };
    let created = agent(home, &key, op.clone()).await;
    let mut daemon = daemon
        .restart_at(home, created["next_run_at"].as_i64().unwrap())
        .await;
    let job = wait_job(home, &key, "snapshot", |row| {
        row["last_run"]["state"] == "pending"
    })
    .await;
    let id = Uuid::parse_str(job["last_run"]["id"].as_str().unwrap()).unwrap();
    let pending = owner(OwnerOp::WakeSpawnPending { after: None })
        .await
        .unwrap();
    let child = &pending["runs"][0];
    assert_eq!(child["agent"], identity["agent"]["id"]);
    assert_eq!(child["prompt"], "Review today's build");
    assert_eq!(child["context"], "Only check project Delta.");
    assert!(child["binding_tag"].is_string());
    let page = owner(OwnerOp::WakeTriggers {
        node: None,
        after: None,
    })
    .await
    .unwrap();
    assert_eq!(page["jobs"][0]["last_run"], job["last_run"]);
    assert_eq!(page["jobs"][0]["chat"], "launch-owner");
    assert!(page["next"].is_null());
    let claimed = || owner(OwnerOp::WakeSpawnClaim { id });
    assert_eq!(claimed().await.unwrap()["claimed"], true);
    assert_eq!(claimed().await.unwrap()["claimed"], false);
    daemon = daemon
        .restart_at(home, job["next_run_at"].as_i64().unwrap() + 61)
        .await;
    let after = wait_job(home, &key, "snapshot", |r| {
        r["next_run_at"] != job["next_run_at"]
    })
    .await;
    assert_eq!(after["last_run"]["id"], job["last_run"]["id"]);
    assert_eq!(after["last_run"]["state"], "claimed");
    assert_eq!(
        owner(OwnerOp::WakeSpawnPending { after: None })
            .await
            .unwrap()["runs"],
        json!([])
    );
    let child = Uuid::new_v4().to_string();
    let result = OwnerOp::WakeSpawnResult {
        id,
        child_id: Some(child.clone()),
        error: None,
    };
    assert_eq!(owner(result.clone()).await.unwrap()["recorded"], true);
    assert_eq!(owner(result).await.unwrap()["recorded"], true);
    let done = agent(home, &key, op).await;
    assert_eq!(done["last_run"]["state"], "started");
    assert_eq!(done["last_run"]["child_id"], child);
    assert_eq!(agent(home, &key, AgentOp::Inbox).await, json!([]));
    daemon = daemon
        .restart_at(home, done["next_run_at"].as_i64().unwrap())
        .await;
    let new = wait_job(home, &key, "snapshot", |r| {
        r["last_run"]["state"] == "pending"
    })
    .await;
    assert_ne!(done["last_run"]["id"], new["last_run"]["id"]);
    owner(OwnerOp::RemoveWakeTrigger {
        agent: identity["agent"]["id"].as_str().unwrap().into(),
        name: "snapshot".into(),
    })
    .await
    .unwrap();
    assert_eq!(
        owner(OwnerOp::WakeSpawnClaim {
            id: Uuid::parse_str(new["last_run"]["id"].as_str().unwrap()).unwrap()
        })
        .await
        .unwrap()["claimed"],
        false
    );
    daemon.shutdown().await;
}

fn one_off(
    name: &str,
    deadline: i64,
    prompt: &str,
    action: gent_protocol::wake_schedule::Action,
) -> AgentOp {
    AgentOp::WakeSchedule {
        name: name.into(),
        prompt: prompt.into(),
        schedule: Schedule::Once {
            at: chrono::DateTime::from_timestamp_secs(deadline)
                .unwrap()
                .to_rfc3339(),
        },
        action,
    }
}

async fn run_rpc(home: &Path, action: OwnerOp) -> anyhow::Result<Value> {
    request(
        home,
        Request::Owner {
            credential: config::read_private(&home.join("owner.key"))?,
            action,
        },
    )
    .await
}

fn run_id(job: &Value) -> Uuid {
    Uuid::parse_str(job["last_run"]["id"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn deferred_child_reappears_at_its_persisted_deadline() {
    use gent_protocol::wake_schedule::Action;
    let root = home();
    let home = root.path();
    let mut daemon = Daemon::start(home);
    let key = register(home, "delayed-child").await;
    let due = now() + 600;
    let job = one_off(
        "summary",
        due,
        "Read the summary.",
        Action::NewChat {
            context: String::new(),
        },
    );
    agent(home, &key, job).await;
    daemon = daemon.restart_at(home, due).await;
    let run = wait_job(home, &key, "summary", |j| {
        j["last_run"]["state"] == "pending"
    })
    .await;
    let id = run_id(&run);
    let defer = || OwnerOp::WakeSpawnDeferred {
        id,
        error: "Binding unavailable.".into(),
    };
    let pending = || run_rpc(home, OwnerOp::WakeSpawnPending { after: None });
    let first = run_rpc(home, defer()).await.unwrap();
    assert_eq!(first["recorded"], true);
    let retry = first["retry_at"].as_i64().unwrap();
    assert_eq!(retry, due + 60);
    daemon = daemon.restart_at(home, retry - 1).await;
    assert_eq!(pending().await.unwrap()["runs"], json!([]));
    assert_eq!(run_rpc(home, defer()).await.unwrap()["recorded"], false);
    assert_eq!(
        run_rpc(home, OwnerOp::WakeSpawnClaim { id }).await.unwrap()["claimed"],
        false
    );
    daemon = daemon.restart_at(home, retry).await;
    assert_eq!(pending().await.unwrap()["runs"][0]["id"], id.to_string());
    let second = run_rpc(home, defer()).await.unwrap();
    assert_eq!(second["retry_at"], retry + 60);
    let listing = agent(home, &key, AgentOp::WakeSchedules).await;
    assert!(listing["jobs"][0]["next_run_at"].is_null());
    assert_eq!(
        listing["jobs"][0]["last_run"]["retry_at"],
        second["retry_at"]
    );
    let result = OwnerOp::WakeSpawnResult {
        id,
        child_id: None,
        error: Some("Launch failed.".into()),
    };
    assert_eq!(
        run_rpc(home, result.clone()).await.unwrap(),
        json!({"recorded":false,"gone":false})
    );
    agent(
        home,
        &key,
        AgentOp::WakeUnschedule {
            name: "summary".into(),
        },
    )
    .await;
    assert_eq!(run_rpc(home, defer()).await.unwrap()["recorded"], false);
    assert_eq!(
        run_rpc(home, result).await.unwrap(),
        json!({"recorded":false,"gone":true})
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn external_wake_adapter_can_schedule_messages_but_not_native_children() {
    use gent_protocol::wake_schedule::Action;
    let root = home();
    let home = root.path();
    let daemon = Daemon::start(home);
    let key = config::secret();
    agent(
        home,
        &key,
        AgentOp::Register {
            name: "External".into(),
            provider: "external".into(),
        },
    )
    .await;
    let due = now() + 600;
    let ordinary = one_off("review", due, "Read the summary.", Action::WakeChat);
    let saved = agent(home, &key, ordinary.clone()).await;
    let child = one_off(
        "review",
        due,
        "Read the summary.",
        Action::NewChat {
            context: String::new(),
        },
    );
    let error = request(
        home,
        Request::Agent {
            credential: key.clone(),
            action: child,
        },
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("new_chat requires"));
    assert_eq!(agent(home, &key, ordinary).await, saved);
    daemon.shutdown().await;
}

#[tokio::test]
async fn edit_replaces_pending_spawn_and_defers_new_one_shot_until_previous_claim_finishes() {
    use gent_protocol::wake_schedule::Action;
    let root = home();
    let home = root.path();
    let mut daemon = Daemon::start(home);
    let key = register(home, "edited-chat").await;
    let start = now() + 600;
    let job = |deadline, prompt, context: &str| {
        one_off(
            "daily",
            deadline,
            prompt,
            Action::NewChat {
                context: context.into(),
            },
        )
    };
    agent(home, &key, job(start, "Superseded task", "old context")).await;
    daemon = daemon.restart_at(home, start).await;
    let old = wait_job(home, &key, "daily", |j| j["last_run"]["state"] == "pending").await;

    let replaced = agent(home, &key, job(start + 10, "First task", "first context")).await;
    assert!(replaced["last_run"].is_null());
    assert_eq!(
        run_rpc(home, OwnerOp::WakeSpawnClaim { id: run_id(&old) })
            .await
            .unwrap()["claimed"],
        false
    );

    daemon = daemon.restart_at(home, start + 10).await;
    let first = wait_job(home, &key, "daily", |j| j["last_run"]["state"] == "pending").await;
    let claimed = run_id(&first);
    assert_eq!(
        run_rpc(home, OwnerOp::WakeSpawnClaim { id: claimed })
            .await
            .unwrap()["claimed"],
        true
    );
    let new_due = start + 20;
    let edit = job(new_due, "Second task", "second context");
    let saved = agent(home, &key, edit.clone()).await;
    assert_eq!(run_id(&saved), claimed);
    assert_eq!(saved["last_run"]["state"], "claimed");
    assert_eq!(saved["next_run_at"], new_due);
    assert_eq!(agent(home, &key, edit.clone()).await, saved);

    daemon = daemon.restart_at(home, new_due + 9).await;
    let blocked = wait_job(home, &key, "daily", |j| j["retry_at"].is_i64()).await;
    assert_eq!(blocked["next_run_at"], new_due);
    assert_eq!(blocked["last_run"], saved["last_run"]);
    assert_eq!(
        run_rpc(home, OwnerOp::WakeSpawnPending { after: None })
            .await
            .unwrap()["runs"],
        json!([])
    );

    let child = Uuid::new_v4().to_string();
    let result = OwnerOp::WakeSpawnResult {
        id: claimed,
        child_id: Some(child.clone()),
        error: None,
    };
    assert_eq!(
        run_rpc(home, result.clone()).await.unwrap()["recorded"],
        true
    );
    assert_eq!(
        agent(home, &key, edit.clone()).await["last_run"]["child_id"],
        child
    );
    daemon = daemon
        .restart_at(home, blocked["retry_at"].as_i64().unwrap())
        .await;
    let next = wait_job(home, &key, "daily", |j| j["last_run"]["state"] == "pending").await;
    assert_ne!(run_id(&next), claimed);
    assert_eq!(next["last_run"]["scheduled_at"], new_due);
    assert!(next["next_run_at"].is_null() && next["retry_at"].is_null());
    let pending = run_rpc(home, OwnerOp::WakeSpawnPending { after: None })
        .await
        .unwrap();
    let runs = pending["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], next["last_run"]["id"]);
    assert_eq!(runs[0]["prompt"], "Second task");
    assert_eq!(runs[0]["context"], "second context");
    assert_eq!(run_rpc(home, result).await.unwrap()["recorded"], false);
    assert_eq!(agent(home, &key, edit).await, next);
    daemon.shutdown().await;
}

#[tokio::test]
async fn ordinary_wakes_and_child_launches_share_a_budget_across_job_names() {
    use gent_protocol::wake_schedule::Action;
    let root = home();
    let home = root.path();
    let mut daemon = Daemon::start(home);
    let key = register(home, "budget-chat").await;
    let due = now() + 600;
    for (name, action) in [
        ("first", Action::WakeChat),
        (
            "middle",
            Action::NewChat {
                context: String::new(),
            },
        ),
        ("last", Action::WakeChat),
    ] {
        agent(home, &key, one_off(name, due, "Check the report.", action)).await;
    }
    daemon = daemon.restart_at(home, due).await;
    let first = wait_job(home, &key, "first", |j| j["last_message_id"].is_string()).await;
    let middle = wait_job(home, &key, "middle", |j| {
        j["last_run"]["state"] == "pending"
    })
    .await;
    let last = wait_job(home, &key, "last", |j| j["last_message_id"].is_string()).await;
    let ordinary = |action| Request::Agent {
        credential: key.clone(),
        action,
    };
    let spawn = OwnerOp::WakeSpawnClaim {
        id: run_id(&middle),
    };
    assert_eq!(
        request(
            home,
            ordinary(Fixture::claim(first["last_message_id"].as_str().unwrap()))
        )
        .await
        .unwrap()["may_submit"],
        true
    );
    agent(
        home,
        &key,
        AgentOp::WakeUnschedule {
            name: "first".into(),
        },
    )
    .await;
    assert!(
        run_rpc(home, spawn.clone())
            .await
            .unwrap_err()
            .to_string()
            .contains("wake budget")
    );

    daemon = daemon.restart_at(home, due + 5).await;
    assert_eq!(run_rpc(home, spawn).await.unwrap()["claimed"], true);
    agent(
        home,
        &key,
        AgentOp::WakeUnschedule {
            name: "middle".into(),
        },
    )
    .await;
    let last_claim = Fixture::claim(last["last_message_id"].as_str().unwrap());
    assert!(
        request(home, ordinary(last_claim.clone()))
            .await
            .unwrap_err()
            .to_string()
            .contains("wake budget")
    );
    daemon = daemon.restart_at(home, due + 10).await;
    assert_eq!(
        request(home, ordinary(last_claim)).await.unwrap()["may_submit"],
        true
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn cancelled_claim_can_finish_on_either_side_of_a_recreation() {
    use gent_protocol::wake_schedule::Action;
    for recreate_first in [false, true] {
        let root = home();
        let home = root.path();
        let mut daemon = Daemon::start(home);
        let key = register(home, "cancel-chat").await;
        let due = now() + 600;
        let make = |at| {
            one_off(
                "build",
                at,
                "Read the build status.",
                Action::NewChat {
                    context: String::new(),
                },
            )
        };
        agent(home, &key, make(due)).await;
        daemon = daemon.restart_at(home, due).await;
        let first = wait_job(home, &key, "build", |j| j["last_run"]["state"] == "pending").await;
        let id = run_id(&first);
        assert_eq!(
            run_rpc(home, OwnerOp::WakeSpawnClaim { id }).await.unwrap()["claimed"],
            true
        );
        let cancel = AgentOp::WakeUnschedule {
            name: "build".into(),
        };
        assert_eq!(agent(home, &key, cancel.clone()).await["removed"], true);
        assert_eq!(agent(home, &key, cancel).await["removed"], false);
        daemon = daemon.restart_at(home, due + 10).await;
        assert_eq!(
            agent(home, &key, AgentOp::WakeSchedules).await["jobs"],
            json!([])
        );
        let owner = run_rpc(
            home,
            OwnerOp::WakeTriggers {
                node: None,
                after: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(owner["jobs"], json!([]));
        let replacement = make(due + 30);
        if recreate_first {
            let saved = agent(home, &key, replacement.clone()).await;
            assert_eq!(run_id(&saved), id);
            assert_eq!(saved["last_run"]["state"], "claimed");
        }
        let result = OwnerOp::WakeSpawnResult {
            id,
            child_id: None,
            error: Some("Child launch failed.".into()),
        };
        assert_eq!(
            run_rpc(home, result.clone()).await.unwrap()["recorded"],
            true
        );
        if !recreate_first {
            let db = Connection::open(home.join("state.sqlite3")).unwrap();
            assert_eq!(
                db.query_row("SELECT COUNT(*) FROM wake_jobs", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
        let saved = agent(home, &key, replacement).await;
        if recreate_first {
            assert_eq!(saved["last_run"]["state"], "failed");
        } else {
            assert!(saved["last_run"].is_null());
        }
        daemon = daemon.restart_at(home, due + 30).await;
        let replacement =
            wait_job(home, &key, "build", |j| j["last_run"]["state"] == "pending").await;
        assert_ne!(run_id(&replacement), id);
        assert_eq!(run_rpc(home, result).await.unwrap()["recorded"], false);
        assert_eq!(
            agent(home, &key, AgentOp::WakeSchedules).await["jobs"],
            json!([replacement])
        );
        daemon.shutdown().await;
    }
}

#[tokio::test]
async fn busy_second_intervals_keep_cadence_without_rechecking_every_slot() {
    use gent_protocol::wake_schedule::Action;
    let root = home();
    let home = root.path();
    let mut daemon = Daemon::start(home);
    let key = register(home, "frequent-jobs").await;
    // Create both schedules at the same synthetic second, even on a slow runner.
    let start = now() + 600;
    daemon = daemon.restart_at(home, start - 1).await;
    for (name, action) in [
        ("message", Action::WakeChat),
        (
            "child",
            Action::NewChat {
                context: String::new(),
            },
        ),
    ] {
        agent(
            home,
            &key,
            AgentOp::WakeSchedule {
                name: name.into(),
                prompt: "Measure.".into(),
                schedule: Schedule::Interval { seconds: 1 },
                action,
            },
        )
        .await;
    }
    daemon = daemon.restart_at(home, start).await;
    let child = wait_job(home, &key, "child", |j| j["last_run"]["state"] == "pending").await;
    let message = wait_job(home, &key, "message", |j| j["last_message_id"].is_string()).await;
    daemon = daemon.restart_at(home, start + 1).await;
    let retry = start + 6;
    for name in ["message", "child"] {
        let job = wait_job(home, &key, name, |j| j["retry_at"].is_i64()).await;
        assert_eq!(job["next_run_at"], start + 2);
        assert_eq!(job["retry_at"], retry);
    }
    daemon = daemon.restart_at(home, start + 3).await;
    let rows = agent(home, &key, AgentOp::WakeSchedules).await;
    assert!(
        rows["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|j| j["next_run_at"] == start + 2)
    );
    agent(
        home,
        &key,
        AgentOp::Ack {
            message_id: message["last_message_id"].as_str().unwrap().into(),
        },
    )
    .await;
    let id = run_id(&child);
    assert_eq!(
        run_rpc(home, OwnerOp::WakeSpawnClaim { id }).await.unwrap()["claimed"],
        true
    );
    assert_eq!(
        run_rpc(
            home,
            OwnerOp::WakeSpawnResult {
                id,
                child_id: Some(Uuid::new_v4().to_string()),
                error: None
            }
        )
        .await
        .unwrap()["recorded"],
        true
    );
    daemon = daemon.restart_at(home, retry).await;
    let sent = wait_job(home, &key, "message", |j| {
        j["last_message_id"] != message["last_message_id"]
    })
    .await;
    let pending = wait_job(home, &key, "child", |j| run_id(j) != id).await;
    assert_eq!(sent["next_run_at"], retry + 1);
    assert_eq!(pending["next_run_at"], retry + 1);
    assert!(sent["retry_at"].is_null() && pending["retry_at"].is_null());
    daemon.shutdown().await;
}
