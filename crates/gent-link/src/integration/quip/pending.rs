//! The Gent daemon owns delivery even while Quip's per-chat MCP child is closed.
use super::{Destination, config, folder};
use anyhow::{Context, Result};
use std::{collections::BTreeMap, path::Path, time::Duration};
use tokio::{task::JoinSet, time::Instant};

#[derive(Default)]
struct Pending {
    deadlines: super::super::pending::Deadlines,
    after: Option<String>,
    retry: BTreeMap<String, Instant>,
}

impl Pending {
    async fn tick(&mut self, home: &Path) -> Result<()> {
        let cfg = config::load(home)?;
        let folder = folder(home, &cfg);
        if !folder.is_dir() {
            self.after = None;
            self.retry.clear();
            return Ok(());
        }
        let page =
            super::super::pending::page(home, self.after.clone(), false, &mut self.deadlines)
                .await?;
        let now = Instant::now();
        self.retry.retain(|_, at| *at > now);
        self.after = page.next;
        let mut jobs = JoinSet::new();
        let mut error = None;
        for (agent, tag) in page.binding_tags {
            if self.retry.contains_key(&agent) {
                continue;
            }
            let destination = match Destination::load(&folder, &tag, &cfg) {
                Ok(Some(destination)) => destination,
                Ok(None) => continue,
                Err(e) => {
                    error = Some(e);
                    self.retry.insert(agent, now + Duration::from_secs(60));
                    continue;
                }
            };
            let home = home.to_owned();
            let cursor = agent.clone();
            jobs.spawn(async move { (agent, destination.dispatch(&home).await) });
            if jobs.len() >= 4 {
                self.after = Some(cursor);
                break;
            }
        }
        while let Some(result) = jobs.join_next().await {
            let (agent, outcome) = result.context("Quip wake worker stopped unexpectedly")?;
            if let Err(e) = outcome {
                self.retry
                    .insert(agent, Instant::now() + Duration::from_secs(30));
                error = Some(e);
            }
        }
        error.map_or(Ok(()), Err)
    }
}

pub(crate) async fn maintain(home: &Path, mut changes: tokio::sync::watch::Receiver<()>) {
    let mut pending = Pending::default();
    let mut previous = None;
    loop {
        let error = pending.tick(home).await.err().map(|e| e.to_string());
        if previous != error {
            if let Some(reason) = &error {
                eprintln!("Gent Quip delivery pending: {reason}");
            }
            previous = error;
        }
        super::super::pending::wait(
            &mut pending.deadlines,
            &mut changes,
            pending.after.is_some() && previous.is_none(),
        )
        .await;
    }
}
