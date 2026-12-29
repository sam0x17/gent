//! One node-local demand page drives managed wake delivery and discovery recovery.
use super::{config, discovery, refresh, wake};
use anyhow::{Result, ensure};
use gent_protocol::OwnerOp;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};

use tokio::time::Instant;

const ATTEMPTS_PER_TICK: usize = 8;

#[derive(Deserialize)]
pub(super) struct Page {
    agents: BTreeSet<String>,
    #[serde(default)]
    submitted_replies: BTreeMap<String, String>,
    pub(super) next: Option<String>,
    #[serde(default)]
    pub(super) binding_tags: BTreeMap<String, String>,
    #[serde(default)]
    claim_after_seconds: BTreeMap<String, u64>,
}

#[derive(Default)]
pub(super) struct Deadlines(Option<Instant>);

impl Deadlines {
    // Carry the earliest deadline across a paged scan. Defer only fresh
    // claims. A submitted reply still needs its ordinary receipt check.
    fn apply(&mut self, page: &mut Page) {
        for (id, seconds) in &page.claim_after_seconds {
            if !page.agents.remove(id) {
                continue;
            }
            if !page.submitted_replies.contains_key(id) {
                page.binding_tags.remove(id);
            }
            let at = Instant::now() + Duration::from_secs((*seconds).clamp(1, 5));
            self.0 = Some(self.0.map_or(at, |previous| at.min(previous)));
        }
    }
}

pub(super) async fn page(
    home: &Path,
    after: Option<String>,
    include_submitted_replies: bool,
    deadlines: &mut Deadlines,
) -> Result<Page> {
    let mut page = serde_json::from_value(
        crate::owner(
            home,
            OwnerOp::WakePendingAgents {
                after,
                include_submitted_replies,
            },
        )
        .await?,
    )?;
    deadlines.apply(&mut page);
    Ok(page)
}

#[derive(Default)]
pub(crate) struct Pending {
    deadlines: Deadlines,
    after: Option<String>,
    recovery_errors: BTreeMap<String, String>,
}

impl Pending {
    pub(crate) async fn tick(&mut self, home: &Path) -> Result<()> {
        let cfg = config::load(home)?;
        let folder = wake::codex_binding_dir(home, &cfg);
        let has_codex_bindings = folder.is_dir();
        if !has_codex_bindings && !cfg.discovery()?.enabled {
            self.after = None;
            return Ok(());
        }
        let page = page(
            home,
            self.after.clone(),
            has_codex_bindings,
            &mut self.deadlines,
        )
        .await?;
        let recipients: BTreeSet<_> = page
            .agents
            .iter()
            .chain(page.submitted_replies.keys())
            .collect();
        if recipients.is_empty() {
            self.after = page.next;
            return Ok(());
        }
        let recoveries = if page.agents.is_empty() {
            Ok(BTreeMap::new())
        } else {
            discovery::pending_recoveries(home, &cfg)
        };
        let bindings = refresh::codex_sockets(home).and_then(|endpoints| {
            wake::pending_codex_bindings(&folder, &cfg, &page.binding_tags, &endpoints)
        });
        let mut attempted = 0;
        let mut failed = false;
        // Advance for skipped and failed recipients as well. Persistent work
        // on the first page cannot starve later pages or the next cycle.
        for &id in &recipients {
            let fresh = page.agents.contains(id);
            let recovery = recoveries
                .as_ref()
                .ok()
                .and_then(|r| r.get(id))
                .filter(|_| fresh);
            let binding = bindings.as_ref().ok().and_then(|b| b.get(id));
            if recovery.is_some() || binding.is_some() {
                if attempted == ATTEMPTS_PER_TICK {
                    break;
                }
                attempted += 1;
            }
            self.after = Some(id.clone());
            if let Some((socket, thread)) = binding {
                failed |= crate::wake::codex::catch_up(
                    home,
                    socket,
                    thread,
                    id,
                    fresh,
                    page.submitted_replies.get(id).map(String::as_str),
                )
                .await
                .is_err();
            }
            if let Some(entry) = recovery {
                match discovery::recover_pending(home, &cfg, id, entry).await {
                    Ok(()) => {
                        self.recovery_errors.remove(id);
                    }
                    Err(error) => {
                        let error = error.to_string();
                        if self.recovery_errors.get(id) != Some(&error) {
                            eprintln!("Gent discovered chat {id}: {error}");
                            self.recovery_errors.insert(id.clone(), error);
                        }
                    }
                }
            }
        }
        if self.after.as_ref() == recipients.last().copied() {
            self.after = page.next;
        }
        recoveries?;
        bindings?;
        ensure!(
            !failed,
            "Codex wake endpoint unavailable or submission uncertain"
        );
        Ok(())
    }
}

// Each consumer subscribes independently. A commit during a slow host call
// stays pending until that consumer is ready. Keep the periodic sweep for
// host restarts, leases and work committed before startup.
pub(super) async fn wait(
    deadlines: &mut Deadlines,
    changes: &mut tokio::sync::watch::Receiver<()>,
    more: bool,
) {
    if more {
        tokio::task::yield_now().await;
    } else {
        let at = deadlines
            .0
            .take()
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(5));
        tokio::select! {
            Ok(()) = changes.changed() => {}
            _ = tokio::time::sleep_until(at) => {}
        }
    }
}

pub(crate) async fn maintain(home: &Path, mut changes: tokio::sync::watch::Receiver<()>) {
    let mut pending = Pending::default();
    let mut previous = None;
    loop {
        let error = pending.tick(home).await.err().map(|e| e.to_string());
        if error != previous {
            if let Some(error) = &error {
                eprintln!("Gent pending delivery: {error}");
            }
            previous = error;
        }
        wait(
            &mut pending.deadlines,
            &mut changes,
            pending.after.is_some() && previous.is_none(),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn committed_mail_and_queued_pages_bypass_the_fallback_timer() {
        let (tx, mut changes) = tokio::sync::watch::channel(());
        let start = Instant::now();
        let mut deadlines = Deadlines::default();
        tx.send_replace(());
        wait(&mut deadlines, &mut changes, false).await;
        wait(&mut deadlines, &mut changes, true).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        wait(&mut deadlines, &mut changes, false).await;
        assert_eq!(start.elapsed(), Duration::from_secs(5));
    }

    #[tokio::test(start_paused = true)]
    async fn a_fast_followup_waits_only_for_its_own_claim_budget() {
        let mut first: Page = serde_json::from_value(serde_json::json!({
            "agents":["a","b","c"],"binding_tags":{"a":"one","b":"two","c":"three"},
            "claim_after_seconds":{"a":2,"b":3},"submitted_replies":{"b":"old"},"next":"c"
        }))
        .unwrap();
        let mut deadlines = Deadlines::default();
        deadlines.apply(&mut first);
        assert_eq!(first.agents, BTreeSet::from(["c".to_owned()]));
        assert!(!first.binding_tags.contains_key("a"));
        assert_eq!(first.binding_tags["b"], "two");
        let (_tx, mut changes) = tokio::sync::watch::channel(());
        let start = Instant::now();
        wait(&mut deadlines, &mut changes, true).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        tokio::time::advance(Duration::from_secs(1)).await;
        wait(&mut deadlines, &mut changes, false).await;
        assert_eq!(start.elapsed(), Duration::from_secs(2));
    }
}
