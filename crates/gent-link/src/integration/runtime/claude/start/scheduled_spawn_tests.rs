//! Exercise the desktop owner RPC, daemon timer and native worker in one
//! disposable profile. Only the external Claude executable is synthetic.
use super::{test_support::Running, *};
use crate::integration::scheduled_spawn;
use gent_protocol::{
    OwnerOp,
    wake_schedule::{Action, Schedule},
};
use std::fs;

const WORKER_HOME: &str = "GENT_TEST_SCHEDULED_CLAUDE_HOME";
const TEST: &str = "integration::runtime::claude::start::scheduled_spawn_tests::scheduled_claude_worker_records_one_child";

async fn job(home: &Path) -> Result<Value> {
    let page = crate::owner(
        home,
        OwnerOp::WakeTriggers {
            node: None,
            after: None,
        },
    )
    .await?;
    let jobs = page["jobs"].as_array().context("missing trigger rows")?;
    ensure!(jobs.len() == 1, "expected one fixture trigger");
    Ok(jobs[0].clone())
}

async fn run_worker(home: &Path) -> Result<()> {
    let started = async {
        loop {
            let row = job(home).await?;
            let last = &row["last_run"];
            if last["state"] == "started" {
                return Ok::<_, anyhow::Error>(last.clone());
            }
            ensure!(
                last["error"].is_null() && last["state"] != "failed",
                "fixture launch failed: {last}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let receipt = tokio::select! {
        _ = scheduled_spawn::maintain(home) => anyhow::bail!("worker stopped"),
        result = tokio::time::timeout(Duration::from_secs(20), started) => result??,
    };
    // Start the next pass from the beginning, as on a worker restart.
    scheduled_spawn::tick(home, &mut None).await?;
    assert_eq!(job(home).await?["last_run"], receipt);
    Ok(())
}

#[tokio::test]
async fn scheduled_claude_worker_records_one_child() -> Result<()> {
    if let Some(home) = std::env::var_os(WORKER_HOME) {
        return run_worker(Path::new(&home)).await;
    }

    let running = Running::new().await;
    let fixture = &running.fixture;
    let dir = &fixture.directory;
    let child = uuid::Uuid::new_v4().to_string();
    let parent_row = running.row(Some(23));
    let mut child_row = parent_row.clone();
    child_row["sessionId"] = json!(child);
    child_row["id"] = json!(&child[..8]);
    fs::write(dir.join("before.json"), serde_json::to_vec(&[&parent_row])?)?;
    fs::write(
        dir.join("after.json"),
        serde_json::to_vec(&[parent_row, child_row])?,
    )?;
    let prompt = "Review the fixture results.\nReport \"pass\" or \"fail\".";
    let context = "Project Delta only.\nPreserve $literal and trailing space. ";
    let input =
        format!("Scheduled wake for your job review.\n\n{prompt}\n\nSaved context:\n{context}");
    let first_turn = json!({
        "type":"user", "sessionId":child, "cwd":dir, "isSidechain":false, "parentUuid":null,
        "message":{"role":"user", "content":input}, "turnPosition":{"promptIndex":1}
    });
    config::private_dir(&dir.join("projects/test"))?;
    config::write_private(
        &dir.join("projects/test/first-turn"),
        format!("{first_turn}\n").as_bytes(),
    )?;
    fixture.script(&format!(
        r#"set -eu
if [ "$1" = agents ]; then
    if [ -f "$CLAUDE_CONFIG_DIR/launches" ]; then
        exec /bin/cat "$CLAUDE_CONFIG_DIR/after.json"
    fi
    exec /bin/cat "$CLAUDE_CONFIG_DIR/before.json"
fi
[ "$PWD" = "$CLAUDE_CONFIG_DIR" ]
[ "$#" = 5 ] && [ "$1" = --bg ] && [ "$2" = --inherit-permission-mode ] &&
    [ "$3" = default ] && [ "$4" = -- ] || exit 1
printf '%s' "$5" > "$CLAUDE_CONFIG_DIR/prompt"
printf 'launch\n' >> "$CLAUDE_CONFIG_DIR/launches"
/bin/mv "$CLAUDE_CONFIG_DIR/projects/test/first-turn" "$CLAUDE_CONFIG_DIR/projects/test/{child}.jsonl"
printf 'backgrounded · {}\n'
"#,
        &child[..8]
    ));
    let bin = fixture.home.join("worker-bin");
    fs::create_dir(&bin)?;
    fs::copy(&fixture.binary, bin.join("claude"))?;

    let at = chrono::DateTime::from_timestamp_secs(gent_daemon::store::now() + 2).unwrap();
    crate::owner(
        &fixture.home,
        OwnerOp::SetWakeTrigger {
            agent: running.agent.clone(),
            name: "review".into(),
            prompt: prompt.into(),
            schedule: Schedule::Once {
                at: at.to_rfc3339(),
            },
            action: Action::NewChat {
                context: context.into(),
            },
        },
    )
    .await?;

    let occurrence = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let row = job(&fixture.home).await?;
            if row["last_run"]["state"] == "pending" {
                break Ok::<_, anyhow::Error>(row["last_run"]["id"].clone());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;

    // Keep executable lookup and user profile changes local to the subprocess.
    let mut worker = tokio::process::Command::new(std::env::current_exe()?)
        .args(["--exact", TEST, "--nocapture"])
        .env_clear()
        .env("PATH", &bin)
        .env("HOME", &fixture.home)
        .env(WORKER_HOME, &fixture.home)
        .current_dir(dir)
        .kill_on_drop(true)
        .spawn()?;
    ensure!(
        tokio::time::timeout(Duration::from_secs(30), worker.wait())
            .await??
            .success(),
        "scheduled worker fixture failed"
    );

    assert_eq!(fs::read_to_string(dir.join("launches"))?, "launch\n");
    assert_eq!(fs::read_to_string(dir.join("prompt"))?, input);
    let row = job(&fixture.home).await?;
    assert_eq!(row["agent"], running.agent);
    assert_eq!(row["last_run"]["state"], "started");
    assert_eq!(row["last_run"]["id"], occurrence);
    assert_eq!(row["last_run"]["child_id"], child);
    assert_ne!(child, running.session);
    assert!(row["next_run_at"].is_null());
    Ok(())
}
