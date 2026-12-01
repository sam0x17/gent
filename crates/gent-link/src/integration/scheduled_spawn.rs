//! Start a fresh managed conversation only after the daemon durably awards the occurrence.
pub(crate) mod policy;

use super::{Host, config, executable, refresh, runtime::fresh_claude, wake};
use crate::wake::codex::fresh as fresh_codex;
use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream};
use gent_protocol::{AgentOp, OwnerOp, Request};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
struct Page {
    runs: Vec<Run>,
    next: Option<String>,
}

#[derive(Deserialize)]
struct Run {
    id: Uuid,
    agent: String,
    provider: String,
    name: String,
    prompt: String,
    context: String,
    binding_tag: String,
}

impl Run {
    fn input(&self) -> String {
        let mut text = format!(
            "Scheduled wake for your job {}.\n\n{}",
            self.name, self.prompt
        );
        if !self.context.is_empty() {
            text.push_str("\n\nSaved context:\n");
            text.push_str(&self.context);
        }
        text
    }
}

enum Prepared {
    Codex(fresh_codex::Chat),
    Claude(fresh_claude::Chat),
}

const UNBOUND: &str = "Managed native chat binding unavailable.";
const NATIVE: &str = "Native parent session or working directory unavailable.";
const MANAGED: &str = "Managed host profile unavailable.";
const DENIED: &str = "Scheduled launch authorization unavailable.";

async fn prepare(home: &Path, run: &Run) -> Result<Prepared, &'static str> {
    let cfg = config::load(home).map_err(|_| MANAGED)?;
    match run.provider.as_str() {
        "codex" => {
            let sockets = refresh::codex_sockets(home).map_err(|_| MANAGED)?;
            let tags = BTreeMap::from([(run.agent.clone(), run.binding_tag.clone())]);
            let (socket, thread) = wake::pending_codex_bindings(
                &wake::codex_binding_dir(home, &cfg),
                &cfg,
                &tags,
                &sockets,
            )
            .map_err(|_| UNBOUND)?
            .remove(&run.agent)
            .ok_or(UNBOUND)?;
            let registry = wake::Registry::codex(home, &socket).map_err(|_| UNBOUND)?;
            let credential = registry
                .credential(&thread)
                .map_err(|_| UNBOUND)?
                .ok_or(UNBOUND)?;
            let who = gent_daemon::request(
                home,
                Request::Agent {
                    credential,
                    action: AgentOp::Identity,
                },
            )
            .await
            .map_err(|_| UNBOUND)?;
            if who["agent"]["id"] != run.agent
                || who["agent"]["node_id"] != cfg.node.id
                || who["cluster_id"] != cfg.cluster.id
            {
                return Err(UNBOUND);
            }
            fresh_codex::Chat::prepare(&socket, thread)
                .await
                .map(Prepared::Codex)
                .map_err(|_| NATIVE)
        }
        "claude-code" => {
            let binary = executable::resolve(Host::ClaudeCode)
                .map_err(|_| "Claude executable unavailable.")?;
            fresh_claude::prepare(home, &cfg, &binary, &run.agent, &run.binding_tag)
                .await
                .map(Prepared::Claude)
        }
        _ => Err(UNBOUND),
    }
}

pub(crate) enum Launch {
    Started(String),
    Failed(&'static str),
}

async fn defer(home: &Path, run: &Run, reason: &str) -> Result<()> {
    let reply = crate::owner(
        home,
        OwnerOp::WakeSpawnDeferred {
            id: run.id,
            error: reason.into(),
        },
    )
    .await?;
    // Another worker may already have deferred or claimed the occurrence,
    // or the owner may have replaced it during native preparation.
    ensure!(
        matches!(
            (reply["recorded"].as_bool(), reply["retry_at"].as_i64()),
            (Some(true), Some(_)) | (Some(false), None)
        ),
        "invalid scheduled launch deferral receipt"
    );
    Ok(())
}

async fn dispatch(home: &Path, run: Run) -> Result<()> {
    let prepared = match tokio::time::timeout(Duration::from_secs(30), prepare(home, &run)).await {
        Ok(Ok(chat)) => chat,
        Ok(Err(reason)) => return defer(home, &run, reason).await,
        Err(_) => return defer(home, &run, NATIVE).await,
    };
    let claim = match crate::owner(home, OwnerOp::WakeSpawnClaim { id: run.id }).await {
        Ok(result) => result,
        Err(_) => return defer(home, &run, DENIED).await,
    };
    if claim["claimed"] != true {
        return Ok(());
    }
    let prompt = run.input();
    // Losing a native receipt leaves the claim unresolved. Retrying either
    // creation or input could launch the same work twice.
    let result = match prepared {
        Prepared::Codex(chat) => chat.launch(run.id, &prompt).await?,
        Prepared::Claude(chat) => chat.launch(&prompt).await?,
    };
    let (child_id, error) = match result {
        Launch::Started(child) => (Some(child), None),
        Launch::Failed(reason) => (None, Some(reason.into())),
    };
    let receipt = OwnerOp::WakeSpawnResult {
        id: run.id,
        child_id,
        error,
    };
    let reply = match crate::owner(home, receipt.clone()).await {
        Ok(reply) => reply,
        // Retry only the idempotent receipt write if its reply was lost.
        Err(_) => crate::owner(home, receipt).await?,
    };
    ensure!(
        reply["recorded"] == true || (reply["recorded"] == false && reply["gone"] == true),
        "scheduled launch result conflicts with the retained occurrence"
    );
    Ok(())
}

pub(crate) async fn tick(home: &Path, after: &mut Option<String>) -> Result<()> {
    let page: Page = serde_json::from_value(
        crate::owner(
            home,
            OwnerOp::WakeSpawnPending {
                after: after.clone(),
            },
        )
        .await?,
    )?;
    ensure!(
        page.runs.len() <= 16
            && page.next.as_ref().is_none_or(|next| {
                page.runs
                    .last()
                    .is_some_and(|run| run.id.to_string() == *next)
                    && after.as_ref().is_none_or(|previous| next > previous)
            }),
        "invalid scheduled chat page"
    );
    *after = page.next;
    // A denied or uncertain occurrence cannot hold the cursor or cancel peers.
    let mut results = stream::iter(page.runs)
        .map(|run| dispatch(home, run))
        .buffer_unordered(4);
    let mut failed = false;
    while let Some(result) = results.next().await {
        failed |= result.is_err();
    }
    ensure!(!failed, "scheduled native chat result unavailable");
    Ok(())
}

pub(crate) async fn maintain(home: &Path) {
    let mut timer = tokio::time::interval(Duration::from_secs(5));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut cursor = None;
    let mut unavailable = false;
    loop {
        timer.tick().await;
        let failed = tick(home, &mut cursor).await.is_err();
        if failed && !unavailable {
            eprintln!("Gent scheduled native chat status unavailable");
        }
        unavailable = failed;
    }
}
