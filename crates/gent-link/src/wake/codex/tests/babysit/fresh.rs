use super::*;
use crate::integration::scheduled_spawn::tick;
use gent_protocol::{
    Effect, OwnerOp, Permission, Policy, Rule, Selector,
    wake_schedule::{Action, Schedule},
};

pub(super) async fn schedule(node: &Node, key: &str, name: &str, at: &str) -> Result<()> {
    agent(
        &node.home,
        key,
        AgentOp::WakeSchedule {
            name: name.into(),
            prompt: "Review this work.".into(),
            schedule: Schedule::Once { at: at.into() },
            action: Action::NewChat {
                context: "Line one.\nLine two.".into(),
            },
        },
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn native_spawn_paginates_past_unbound_jobs_and_preserves_ambiguous_claims() -> Result<()> {
    let node = Node::start().await?;
    let parent = Uuid::now_v7().to_string();
    let root = parent.clone();
    let child = Arc::new(Mutex::new(None::<Value>));
    let submitted = child.clone();
    let cwd = node.root.path().to_owned();
    let host = Fixture::respond(move |request| {
        Some(match request["method"].as_str().unwrap() {
            "thread/read" => {
                assert_eq!(
                    request["params"],
                    json!({"threadId":root,"includeTurns":false})
                );
                json!({"thread":{"id":root,"cwd":cwd,"modelProvider":"synthetic"}})
            }
            "thread/start" => {
                assert_eq!(
                    request["params"],
                    json!({"cwd":cwd,"modelProvider":"synthetic"})
                );
                json!({"thread":{"id":Uuid::now_v7(),"cwd":cwd,"modelProvider":"synthetic","turns":[]}})
            }
            "turn/start" => {
                assert_ne!(request["params"]["threadId"], root);
                let input = request["params"]["input"][0]["text"].as_str().unwrap();
                if input
                    == "Scheduled wake for your job lost.\n\nReview this work.\n\nSaved context:\nLine one.\nLine two."
                {
                    return None;
                }
                assert_eq!(
                    input,
                    "Scheduled wake for your job accepted.\n\nReview this work.\n\nSaved context:\nLine one.\nLine two."
                );
                assert!(
                    submitted
                        .lock()
                        .unwrap()
                        .replace(request["params"]["threadId"].clone())
                        .is_none()
                );
                json!({"turn":{"id":Uuid::now_v7()}})
            }
            other => panic!("unexpected native operation {other}"),
        })
    });
    scheduler::install(&node, &node.root.path().join("managed"), &host.path)?;
    let (_binding, registry, id) = node.register(&host.path, &parent).await?;
    let key = registry.credential(&parent)?.unwrap();
    let spoof = config::secret();
    agent(
        &node.home,
        &spoof,
        AgentOp::Register {
            name: "unbound".into(),
            provider: "codex".into(),
        },
    )
    .await?;
    let at = chrono::DateTime::from_timestamp_secs(gent_daemon::store::now() + 3)
        .unwrap()
        .to_rfc3339();
    for i in 0..16 {
        schedule(&node, &spoof, &format!("unbound-{i}"), &at).await?;
    }
    for name in ["accepted", "lost"] {
        schedule(&node, &key, name, &at).await?;
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let jobs = agent(&node.home, &key, AgentOp::WakeSchedules).await?;
            let spurious = agent(&node.home, &spoof, AgentOp::WakeSchedules).await?;
            if [jobs, spurious].iter().all(|l| {
                l["jobs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|j| j["last_run"]["state"] == "pending")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    let mut policy = Policy::cluster_default();
    policy.rules.push(Rule {
        actor: Selector::Agent(id),
        peer: Selector::All,
        permission: Permission::Receive,
        effect: Effect::Deny,
    });
    crate::owner(&node.home, OwnerOp::SetPolicy { policy }).await?;
    let mut cursor = None;
    tick(&node.home, &mut cursor).await?;
    assert!(cursor.is_some());
    tick(&node.home, &mut cursor).await?;
    assert!(cursor.is_none());
    let blocked = agent(&node.home, &key, AgentOp::WakeSchedules).await?;
    assert!(
        blocked["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|j| j["last_run"]["state"] == "pending"
                && j["last_run"]["error"] == "Scheduled launch authorization unavailable.")
    );
    let unbound = agent(&node.home, &spoof, AgentOp::WakeSchedules).await?;
    assert!(
        unbound["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|j| j["last_run"]["error"] == "Managed native chat binding unavailable.")
    );
    assert!(
        host.requests
            .lock()
            .unwrap()
            .iter()
            .all(|r| r["method"] != "thread/start")
    );
    crate::owner(
        &node.home,
        OwnerOp::SetPolicy {
            policy: Policy::cluster_default(),
        },
    )
    .await?;
    // A lost native reply can surface on either page; neither page is replayed.
    for _ in 0..5 {
        rusqlite::Connection::open(node.home.join("state.sqlite3"))?.execute(
            "UPDATE request_clock SET floor=MAX(floor,unixepoch())+61 WHERE singleton=1",
            [],
        )?;
        let _ = tick(&node.home, &mut cursor).await;
    }
    let jobs = agent(&node.home, &key, AgentOp::WakeSchedules).await?;
    assert_eq!(
        Some(&jobs["jobs"][0]["last_run"]["child_id"]),
        child.lock().unwrap().as_ref()
    );
    assert_eq!(jobs["jobs"][0]["last_run"]["state"], "started");
    assert_eq!(jobs["jobs"][1]["last_run"]["state"], "claimed", "{jobs}");
    assert!(jobs["jobs"][1]["last_run"]["child_id"].is_null());
    let seen = host.requests.lock().unwrap();
    for method in ["thread/start", "turn/start"] {
        assert_eq!(seen.iter().filter(|r| r["method"] == method).count(), 2);
    }
    Ok(())
}
