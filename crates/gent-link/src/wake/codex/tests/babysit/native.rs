//! Opt-in contract test for the installed Codex executable, with an isolated
//! host, Gent node and loopback Responses provider.
use super::*;
use axum::{Json, Router, http::StatusCode, routing::post};
use std::{
    net::SocketAddr,
    process::Stdio,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::{
    net::TcpListener,
    process::{Child, Command},
    time::sleep,
};

async fn last(host: &mut Host, thread: &str) -> Result<Value> {
    let page = host
        .rpc(
            "thread/turns/list",
            json!({"threadId":thread,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"}),
        )
        .await?;
    Ok(page["data"][0].clone())
}

async fn stopped(host: &mut Host, thread: &str, id: &Value, path: &Path) -> Result<()> {
    loop {
        if last(host, thread)
            .await
            .is_ok_and(|t| t["id"] == *id && t["status"] == "failed")
            && matches!(
                host.rpc(
                    "thread/read",
                    json!({"threadId":thread,"includeTurns":false}),
                )
                .await?["thread"]["status"]["type"]
                    .as_str(),
                Some("idle" | "systemError")
            )
            && std::fs::read_to_string(path)?
                .lines()
                .last()
                .is_some_and(|l| l.contains("\"task_complete\""))
        {
            return Ok(());
        }
        sleep(Duration::from_millis(20)).await;
    }
}

async fn start_host(root: &Path, endpoint: SocketAddr) -> Result<(Child, PathBuf)> {
    start_host_with_policy(root, endpoint, "never", "read-only").await
}

async fn start_host_with_policy(
    root: &Path,
    endpoint: SocketAddr,
    approval: &str,
    sandbox: &str,
) -> Result<(Child, PathBuf)> {
    let profile = root.join("codex");
    let work = root.join("work");
    let os_home = root.join("os-home");
    for dir in [&profile, &work, &os_home] {
        config::private_dir(dir)?;
    }
    let sandbox_setting = if sandbox.starts_with(':') {
        "default_permissions"
    } else {
        "sandbox_mode"
    };
    config::write_private(
        &profile.join("config.toml"),
        format!(
            r#"
model = "synthetic"
model_provider = "fixture"
check_for_update_on_startup = false
approval_policy = "{approval}"
{sandbox_setting} = "{sandbox}"
web_search = "disabled"
[analytics]
enabled = false
[features]
goals = true
apps = false
shell_tool = false
multi_agent = false
[model_providers.fixture]
name = "Gent fixture"
base_url = "http://{endpoint}/v1"
wire_api = "responses"
requires_openai_auth = false
request_max_retries = 0
stream_max_retries = 0
"#
        )
        .as_bytes(),
    )?;
    let socket = profile.join("host.sock");
    let mut child = Command::new("codex")
        .current_dir(&work)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").context("missing PATH")?)
        .env("HOME", os_home)
        .env("CODEX_HOME", &profile)
        .env("TMPDIR", root)
        .env("HTTP_PROXY", "http://127.0.0.1:9")
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .args(["app-server", "--listen"])
        .arg(format!("unix://{}", socket.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !socket.exists() {
            ensure!(
                child.try_wait()?.is_none(),
                "Codex app-server exited during startup"
            );
            sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok((child, socket))
}

#[tokio::test]
#[ignore = "requires an installed Codex app-server with native goals"]
async fn installed_codex_resumes_a_usage_limited_and_an_already_active_goal() -> Result<()> {
    let node = Node::start().await?;
    let root = node.root.path();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let endpoint = listener.local_addr()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let received = calls.clone();
    let model = Router::new().route("/v1/responses",post(move || {
        let index = received.fetch_add(1,Ordering::SeqCst);
        async move {
            if index != 0 { std::future::pending::<()>().await; }
            (StatusCode::TOO_MANY_REQUESTS,Json(json!({"error":{"type":"usage_limit_reached","message":"Synthetic quota","plan_type":"plus","resets_at":gent_daemon::store::now()+60}})))
        }
    }));
    let (mut child, socket) = start_host(root, endpoint).await?;
    let work = root.join("work");
    let trial = async {
        let mut host = Host::connect(&socket).await?;
        let thread = host.rpc("thread/start", json!({"cwd":work})).await?["thread"]["id"]
            .as_str()
            .context("missing thread")?
            .to_owned();
        let (_bindings, registry, registered) = node.register(&socket, &thread).await?;
        let params = json!({"threadId":thread});
        host.rpc("thread/goal/set",json!({"threadId":thread,"objective":"Count one synthetic fixture.","status":"active","origin":"user"})).await?;
        loop {
            if host.rpc("thread/goal/get", params.clone()).await?["goal"]["status"]
                == "usageLimited"
                && last(&mut host, &thread).await?["status"] == "failed"
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        sweep(&node.home, &registry, &mut None, Sweep::WakeAndGoals).await?;
        while calls.load(Ordering::SeqCst) < 2 {
            sleep(Duration::from_millis(20)).await;
        }
        let first = last(&mut host, &thread).await?;
        assert_eq!(first["status"], "inProgress");
        assert_eq!(node.notices(&registered).await?, 1);
        // An interrupt creates an idle, still-active goal without editing the
        // host database. The adapter must honor that human stop.
        host.rpc(
            "turn/interrupt",
            json!({"threadId":thread,"turnId":first["id"]}),
        )
        .await?;
        while host
            .rpc(
                "thread/read",
                json!({"threadId":thread,"includeTurns":false}),
            )
            .await?["thread"]["status"]["type"]
            != "idle"
        {
            sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(last(&mut host, &thread).await?["status"], "interrupted");
        sweep(&node.home, &registry, &mut None, Sweep::WakeAndGoals).await?;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            host.rpc("thread/goal/get", params).await?["goal"]["status"],
            "active"
        );

        let resume = json!({"threadId":thread,"status":"active","origin":"automatic"});
        host.rpc("thread/goal/set", resume.clone()).await?;
        while calls.load(Ordering::SeqCst) < 3 {
            sleep(Duration::from_millis(20)).await;
        }
        let second = last(&mut host, &thread).await?;
        assert_ne!(first["id"], second["id"]);
        host.rpc("thread/goal/set", resume).await?;
        sleep(Duration::from_millis(500)).await;
        assert_eq!(last(&mut host, &thread).await?["id"], second["id"]);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        Ok(())
    };
    let result = tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(30),trial) => result?,
        result = axum::serve(listener,model) => {result?; anyhow::bail!("fixture provider stopped")}
    };
    child.kill().await?;
    result
}

fn rollout(path: &Path) -> Result<Vec<Value>> {
    std::fs::read_to_string(path)?
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

fn trigger<'a>(rows: &'a [Value], turn: &Value) -> &'a Value {
    let start = rows
        .iter()
        .map(|row| &row["payload"])
        .find(|p| p["type"] == "task_started" && p["turn_id"] == turn["id"])
        .expect("native turn start");
    assert_eq!(start["started_at"], turn["startedAt"]);
    assert_eq!(start["turn_attribution"]["turn_id"], turn["id"]);
    &start["turn_attribution"]["turn_trigger"]
}

async fn next_block(observer: &mut Host, thread: &str) -> Result<Value> {
    while let Some(frame) = observer.socket.next().await {
        if let Message::Text(text) = frame? {
            let event: Value = serde_json::from_str(&text)?;
            let params = &event["params"];
            if event["method"] == "thread/goal/updated"
                && params["threadId"] == thread
                && params["goal"]["status"] == "blocked"
            {
                return Ok(params.clone());
            }
        }
    }
    anyhow::bail!("fixture host closed before blocked goal update")
}

mod blocked;
mod consecutive;
mod queue;

mod direct_handoff;
mod foreground;
mod handoff;
mod ordinary;
mod output_limit;
mod overlap;

mod failed_wake;

#[tokio::test]
#[ignore = "requires an installed Codex app-server; uses only a disposable profile and loopback model"]
async fn installed_codex_scheduled_spawn_submits_only_to_the_fresh_thread() -> Result<()> {
    scheduled_spawn_trial(false).await
}

#[tokio::test]
#[ignore = "requires an installed Codex app-server; uses only a disposable profile and loopback model"]
async fn installed_codex_scheduled_spawn_preserves_normal_workspace_profile() -> Result<()> {
    scheduled_spawn_trial(true).await
}

async fn scheduled_spawn_trial(named_workspace: bool) -> Result<()> {
    use crate::integration::scheduled_spawn::tick;
    async fn finished(host: &mut Host, id: &str) -> Result<Value> {
        loop {
            let read = host
                .rpc("thread/read", json!({"threadId":id,"includeTurns":true}))
                .await;
            if let Ok(read) = read
                && read["thread"]["turns"][0]["status"] == "failed"
            {
                return Ok(read["thread"].clone());
            }
            sleep(Duration::from_millis(30)).await;
        }
    }
    let node = Node::start().await?;
    let root = node.root.path();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let endpoint = listener.local_addr()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let requests = calls.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener,Router::new().route("/v1/responses",post(move || {
            requests.fetch_add(1,Ordering::SeqCst);
            async {(StatusCode::BAD_REQUEST,Json(json!({"error":{"type":"invalid_request_error","message":"synthetic"}})))}
        }))).await
    });
    let (mut child, socket) = start_host_with_policy(
        root,
        endpoint,
        "on-request",
        if named_workspace {
            ":workspace"
        } else {
            "workspace-write"
        },
    )
    .await?;
    let trial = async {
        let mut host = Host::connect(&socket).await?;
        let work = root.join("work");
        let parent = host
            .rpc(
                "thread/start",
                if named_workspace {
                    json!({"cwd":work})
                } else {
                    json!({"cwd":work,"approvalPolicy":"never","sandbox":"read-only"})
                },
            )
            .await
            .context("start parent")?["thread"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        // Materialize the parent and keep its existing client connected.
        host.submit(&parent, &Uuid::now_v7().to_string(), "Fixture parent.")
            .await
            .context("submit initial parent")?;
        let before = tokio::time::timeout(Duration::from_secs(12), finished(&mut host, &parent))
            .await
            .context("read completed fixture parent")??;
        scheduler::install(&node, &root.join("gent-install"), &socket)?;
        let (_bindings, registry, _agent) = node.register(&socket, &parent).await?;
        let key = registry.credential(&parent)?.unwrap();
        let at = chrono::DateTime::from_timestamp_secs(gent_daemon::store::now() + 2)
            .unwrap()
            .to_rfc3339();
        super::fresh::schedule(&node, &key, "accepted", &at).await?;
        let id = loop {
            tick(&node.home, &mut None).await?;
            let jobs = agent(&node.home, &key, AgentOp::WakeSchedules).await?;
            let run = &jobs["jobs"][0]["last_run"];
            if let Some(id) = run["child_id"].as_str() {
                break id.to_owned();
            }
            ensure!(
                run.is_null() || run["error"].is_null(),
                "scheduled launch unavailable: {}",
                run["error"]
            );
            sleep(Duration::from_millis(50)).await;
        };
        assert_ne!(id, parent);
        let read = tokio::time::timeout(Duration::from_secs(12), finished(&mut host, &id))
            .await
            .context("read completed scheduled child")??;
        assert_eq!(read["turns"].as_array().unwrap().len(), 1);
        let users: Vec<_> = read["turns"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["type"] == "userMessage")
            .collect();
        assert_eq!(users.len(), 1);
        assert_eq!(
            users[0]["content"][0]["text"],
            "Scheduled wake for your job accepted.\n\nReview this work.\n\nSaved context:\nLine one.\nLine two."
        );
        tick(&node.home, &mut None).await?;
        let jobs = agent(&node.home, &key, AgentOp::WakeSchedules).await?;
        assert_eq!(jobs["jobs"][0]["last_run"]["child_id"], id);
        let after = finished(&mut host, &parent).await?;
        assert_eq!(before["turns"], after["turns"]);
        for thread in [&before, &read] {
            let rows = rollout(Path::new(thread["path"].as_str().unwrap()))?;
            let p = &rows
                .iter()
                .find(|r| r["type"] == "turn_context")
                .context("no native turn policy")?["payload"];
            if named_workspace {
                assert_eq!(p["approval_policy"], "on-request");
                assert_eq!(p["active_permission_profile"]["id"], ":workspace");
                assert_eq!(p["sandbox_policy"]["type"], "workspace-write");
            } else {
                assert_eq!(p["approval_policy"], "never");
                assert_eq!(p["sandbox_policy"]["type"], "read-only");
            }
            assert_eq!(p["permission_profile"]["network"], "restricted");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        Ok::<_, anyhow::Error>(())
    };
    let result = tokio::time::timeout(Duration::from_secs(35), trial).await;
    child.kill().await?;
    server.abort();
    result?
}
