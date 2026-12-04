//! Review hosted identities before suspending their carrier. Only the bridge can
//! attest a restored, responsive connector. Signed membership determines its route.
use super::*;
use cohort::{Child, Children, Cohort, Directory, Scope, attempts};
use failover::client::Client;
use futures_util::{StreamExt, stream::FuturesUnordered};
pub(crate) use gent_protocol::SuspensionChat as Chat;
use gent_protocol::{
    SuspensionMove, SuspensionRecovery,
    directory::Entry,
    hosted_mcp::valid_id,
    web_failover::{Control, Handoff},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

mod cohort;
#[cfg(test)]
mod tests;

/// The CLI runs silently. Desktop keeps only the most recent pending step.
#[derive(Clone, Default)]
pub(crate) struct Progress(Option<tokio::sync::watch::Sender<String>>);

impl Progress {
    pub(crate) fn channel() -> (Self, tokio::sync::watch::Receiver<String>) {
        let (tx, rx) = tokio::sync::watch::channel(String::new());
        (Self(Some(tx)), rx)
    }

    pub(crate) fn report(&self, step: &str) {
        if let Some(tx) = &self.0 {
            tx.send_replace(step.to_owned());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Moved {
    pub id: String,
    pub name: String,
    pub chats: Vec<Chat>,
    pub chats_known: bool,
    pub host: String,
    pub host_name: String,
    pub epoch: u64,
    pub generation: u64,
    pub expires_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Recovery {
    pub id: String,
    pub name: String,
    pub chats: Vec<Chat>,
    pub chats_known: bool,
    pub carrier: Option<String>,
    #[serde(default)]
    pub carrier_name: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Unverified {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Plan {
    pub carrier: String,
    #[serde(default)]
    pub carrier_name: String,
    pub revision: u64,
    pub expires_at: u64,
    pub moved: Vec<Moved>,
    pub recovery: Vec<Recovery>,
    pub unverified: Vec<Unverified>,
    scope: Scope,
    request_id: String,
    attempts: BTreeMap<String, Uuid>,
}

impl Plan {
    fn check_current(&self, dir: &Directory, selected: Option<&Children>) -> Result<()> {
        if self.scope == dir.scope
            && self.revision == dir.revision
            && selected.is_none_or(|children| self.attempts == attempts(children))
        {
            return Ok(());
        }
        // Describe signed routes only. A stale approval must never initiate
        // another handoff to produce its diagnostic.
        use crate::display::visible;
        let mut ids: BTreeSet<_> = self.attempts.keys().collect();
        ids.extend(
            dir.nodes
                .values()
                .filter(|n| n.hosted_by.as_deref() == Some(&dir.scope.carrier))
                .map(|n| &n.id),
        );
        if let Some(children) = selected {
            ids.extend(children.keys());
        }
        let mut lines = vec!["The suspension review changed. Suspension was not submitted. Please review again before suspending.".to_owned()];
        for id in ids {
            if let Some(member) = dir.nodes.get(id)
                && let Some(host) = member
                    .hosted_by
                    .as_ref()
                    .and_then(|host| dir.nodes.get(host))
            {
                lines.push(format!(
                    "{} ({}) is now assigned to {} ({}).",
                    visible(&member.name),
                    visible(id),
                    visible(&host.name),
                    visible(&host.id)
                ));
            } else {
                lines.push(format!(
                    "Connector {} has no current signed host assignment.",
                    visible(id)
                ));
            }
        }
        anyhow::bail!("{}", lines.join("\n"))
    }

    pub fn guard_moves(&self) -> Result<Vec<SuspensionMove>> {
        ensure!(
            auth::now()? < self.expires_at,
            "web handoff review expired; review again"
        );
        Ok(self
            .moved
            .iter()
            .map(|m| SuspensionMove {
                web_node: m.id.clone(),
                carrier: m.host.clone(),
                epoch: m.epoch,
                generation: m.generation,
                expires_at: m.expires_at,
            })
            .collect())
    }
    pub fn same_review(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.request_id == other.request_id
            && self.attempts == other.attempts
            && self.revision == other.revision
            && self.recovery == other.recovery
            && self.moved.len() == other.moved.len()
            && self.moved.iter().zip(&other.moved).all(|(a, b)| {
                // Renewed time alone does not change who or what was reviewed.
                let mut prior = a.clone();
                prior.expires_at = b.expires_at;
                prior == *b
            })
            && auth::now().is_ok_and(|now| other.moved.iter().all(|m| now < m.expires_at))
    }

    pub fn guard_recovery(&self) -> Result<Vec<SuspensionRecovery>> {
        let now = auth::now()?;
        ensure!(
            self.moved.iter().all(|m| m.expires_at > now),
            "web handoff readiness expired; review again"
        );
        self.recovery
            .iter()
            .map(|r| {
                ensure!(
                    r.chats_known,
                    "known web chats could not be verified; review again"
                );
                Ok(SuspensionRecovery {
                    web_node: r.id.clone(),
                    carrier: r
                        .carrier
                        .clone()
                        .context("signed web carrier could not be verified; review again")?,
                    chats: r.chats.clone(),
                    reason: r.reason.clone(),
                })
            })
            .collect()
    }
}

pub(crate) async fn prepare(
    home: &Path,
    carrier: &str,
    request_id: &str,
    expected_revision: Option<u64>,
    progress: &Progress,
) -> Result<Plan> {
    ensure!(
        valid_id(carrier) && valid_id(request_id),
        "invalid suspension request or target ID"
    );
    review(
        home,
        carrier,
        request_id,
        ReviewMode::Prepare(expected_revision),
        Duration::from_secs(75),
        progress,
        query,
    )
    .await
}

pub(crate) async fn revalidate(home: &Path, reviewed: &Plan, progress: &Progress) -> Result<Plan> {
    ensure!(
        reviewed.carrier == reviewed.scope.carrier,
        "suspension target changed"
    );
    review(
        home,
        &reviewed.carrier,
        &reviewed.request_id,
        ReviewMode::Revalidate(reviewed),
        Duration::from_secs(15),
        progress,
        query,
    )
    .await
}

fn unavailable(reason: &str) -> Handoff {
    Handoff::Unavailable {
        reason: reason.into(),
    }
}

struct Reply {
    id: String,
    request: Option<Uuid>,
    response: Result<Option<Handoff>>,
}

async fn query(home: &Path, carrier: &str, id: String, request: Option<Uuid>) -> Reply {
    let response = async {
        ensure!(
            node_home::inspect(home)?.service.is_some(),
            "web bridge is not configured"
        );
        let client = Client::new(home, &id)?;
        let operation = match request {
            Some(request) => Control::PrepareCarrierSuspension {
                carrier: carrier.into(),
                request_id: request.to_string(),
            },
            None => Control::InspectCarrierHandoff {
                carrier: carrier.into(),
            },
        };
        let mut reply = client.call(&operation).await?;
        if matches!(reply.0, 408 | 429 | 502..=504) {
            tokio::time::sleep(Duration::from_millis(400)).await;
            reply = client.call(&operation).await?;
        }
        ensure!(reply.0 == 200, "web handoff service unavailable");
        if request.is_some() {
            Ok(Some(serde_json::from_slice(&reply.1)?))
        } else {
            Ok(serde_json::from_slice(&reply.1)?)
        }
    }
    .await;
    Reply {
        id,
        request,
        response,
    }
}

async fn poll(
    home: &Path,
    carrier: &str,
    work: Vec<(String, Option<Uuid>)>,
    until: Instant,
    bridge: &impl AsyncFn(&Path, &str, String, Option<Uuid>) -> Reply,
) -> Vec<Reply> {
    let mut queued = work.into_iter();
    let mut active = FuturesUnordered::new();
    let mut replies = Vec::new();
    loop {
        if Instant::now() >= until {
            return replies;
        }
        while active.len() < 4 {
            let Some((id, request)) = queued.next() else {
                break;
            };
            active.push(bridge(home, carrier, id, request));
        }
        match timeout_at(until, active.next()).await {
            Ok(Some(reply)) => replies.push(reply),
            _ => return replies,
        }
    }
}

type Observations = BTreeMap<String, (Uuid, Handoff)>;

// Only a successful inspection can establish the presence or absence of a
// remote connector's association. A timeout or omitted reply proves neither.
#[derive(Default)]
struct Inspection {
    known: BTreeMap<String, ([u8; 32], u64, bool)>,
}

impl Inspection {
    fn association(&self, member: &cohort::Member) -> Option<bool> {
        let (key, interval, present) = self.known.get(&member.id)?;
        (*key == member.signing_key && *interval == member.transport_revision).then_some(*present)
    }

    fn apply(
        &self,
        cache: &mut Cohort,
        dir: &Directory,
        before: &BTreeMap<String, Uuid>,
    ) -> BTreeSet<String> {
        let mut associated = BTreeSet::new();
        for member in dir.nodes.values() {
            let id = &member.id;
            if member.hosted_by.as_deref() == Some(&dir.scope.carrier) {
                continue;
            }
            let Some(present) = self.association(member) else {
                continue;
            };
            if present {
                associated.insert(id.clone());
            } else if cache
                .children
                .get(id)
                .is_some_and(|child| Some(&child.request) == before.get(id))
            {
                // An earlier inspection cannot retire a newer concurrent attempt.
                cache.children.remove(id);
            }
        }
        associated
    }

    fn unverified(&self, dir: &Directory, selected: &Children) -> Vec<Unverified> {
        dir.nodes
            .values()
            .filter(|node| {
                node.hosted_by.is_some()
                    && !selected.contains_key(&node.id)
                    && self.association(node).is_none()
            })
            .map(|node| Unverified {
                id: node.id.clone(),
                name: node.name.clone(),
            })
            .collect()
    }
}

async fn discover(
    home: &Path,
    dir: &Directory,
    selected: &Children,
    progress: &Progress,
    bridge: &impl AsyncFn(&Path, &str, String, Option<Uuid>) -> Reply,
) -> Inspection {
    let work: Vec<_> = dir
        .nodes
        .values()
        .filter(|n| {
            n.hosted_by
                .as_ref()
                .is_some_and(|host| host != &dir.scope.carrier)
                && !selected.contains_key(&n.id)
        })
        .map(|n| (n.id.clone(), None))
        .collect();
    let mut inspection = Inspection::default();
    if !work.is_empty() {
        progress.report("Checking the bridge for earlier connector handoffs…");
    }
    for reply in poll(
        home,
        &dir.scope.carrier,
        work,
        Instant::now() + Duration::from_secs(5),
        bridge,
    )
    .await
    {
        if let Ok(prior) = reply.response {
            let member = &dir.nodes[&reply.id];
            inspection.known.insert(
                reply.id,
                (
                    member.signing_key,
                    member.transport_revision,
                    prior.is_some(),
                ),
            );
        }
    }
    inspection
}

fn reason(code: &str) -> &'static str {
    // Neither HTTP bodies nor arbitrary bridge text belong in operator output or signed edits.
    match code {
        "expired" => "expired",
        "revoked" => "revoked",
        "unseeded" => "unseeded",
        "carrier_changed" => "carrier_changed",
        "no_standby" => "no_standby",
        "handoff_in_progress" => "handoff_in_progress",
        "replacement_unavailable" => "replacement_unavailable",
        "bridge_unavailable" => "bridge_unavailable",
        _ => "readiness_unknown",
    }
}

struct Ready<'a> {
    host: &'a cohort::Member,
    epoch: u64,
    generation: u64,
    expires_at: u64,
}

fn outcome<'a>(
    dir: &'a Directory,
    id: &str,
    child: &Child,
    observations: &Observations,
    now: u64,
) -> std::result::Result<Ready<'a>, &'static str> {
    let web = dir.nodes.get(id).ok_or("identity_changed")?;
    if web.signing_key != child.key || web.hosted_by.is_none() {
        return Err("identity_changed");
    }
    if web.suspended {
        return Err("suspended");
    }
    let deadline = child.deadline().map_err(|_| "readiness_unknown")?;
    if now >= deadline {
        return Err("expired");
    }
    let Some((_, response)) = observations
        .get(id)
        .filter(|(request, _)| *request == child.request)
    else {
        return Err("not_polled");
    };
    let expires_at = match response {
        Handoff::Unavailable { reason: code } => return Err(reason(code)),
        Handoff::Pending { expires_at } | Handoff::Ready { expires_at, .. } => *expires_at,
    };
    if expires_at <= now {
        return Err("expired");
    }
    if expires_at > deadline || now.saturating_add(305) < deadline {
        return Err("readiness_unknown");
    }
    let Handoff::Ready {
        host,
        epoch,
        generation,
        ..
    } = response
    else {
        return Err("pending");
    };
    if !valid_id(host) || *host == dir.scope.carrier || *epoch == 0 || *generation == 0 {
        return Err("readiness_unknown");
    }
    let host = dir.nodes.get(host).ok_or("route_unconfirmed")?;
    if web.hosted_by.as_deref() != Some(&host.id)
        || host.hosted_by.is_some()
        || host.suspended
        || !host.messaging_enabled
        || !web.messaging_enabled
    {
        return Err("route_unconfirmed");
    }
    Ok(Ready {
        host,
        epoch: *epoch,
        generation: *generation,
        expires_at,
    })
}

pub(super) async fn known_chats(home: &Path) -> Result<BTreeMap<String, Vec<Chat>>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let entries: Vec<Entry> = serde_json::from_value(owner(home, OwnerOp::Agents).await?)?;
    for entry in entries
        .into_iter()
        .filter(|e| !e.retired && !e.agent.revoked)
    {
        let agent = entry.agent;
        groups.entry(agent.node_id).or_default().push(Chat {
            id: agent.id,
            name: agent.name,
        });
    }
    for chats in groups.values_mut() {
        chats.sort_by(|a, b| a.id.cmp(&b.id));
    }
    Ok(groups)
}

async fn check_support(home: &Path, carrier: &str) -> Result<()> {
    let result = owner(
        home,
        OwnerOp::CheckWebSuspensionSupport {
            node_id: carrier.into(),
        },
    )
    .await;
    if let Err(error) = result {
        if error.to_string() == "invalid request" {
            anyhow::bail!(
                "Suspension was not submitted. The local Gent daemon does not recognize the web suspension support check; update the local Gent daemon and retry."
            );
        }
        anyhow::bail!("Suspension was not submitted. {error:#}");
    }
    Ok(())
}

enum ReviewMode<'a> {
    Prepare(Option<u64>),
    Revalidate(&'a Plan),
}

async fn review(
    home: &Path,
    carrier: &str,
    request_id: &str,
    mode: ReviewMode<'_>,
    budget: Duration,
    progress: &Progress,
    bridge: impl AsyncFn(&Path, &str, String, Option<Uuid>) -> Reply,
) -> Result<Plan> {
    let (expected, expected_revision) = match mode {
        ReviewMode::Prepare(revision) => (None, revision),
        ReviewMode::Revalidate(plan) => (Some(plan), None),
    };
    progress.report("Checking signed membership and hosted web connectors…");
    let mut dir = Directory::read(home, carrier).await?;
    let scope = dir.scope.clone();
    ensure!(
        expected_revision.is_none_or(|r| r == dir.revision),
        "suspension changed since this node was displayed; refresh Nodes"
    );
    let until = Instant::now() + budget;
    let review_started = auth::now()?;
    // The in-memory Plan is held by the originating CLI/desktop review. Its
    // attempts were bound to these identities at this exact signed revision.
    let mut pinned = Children::new();
    if let Some(plan) = expected {
        plan.check_current(&dir, None)?;
        for (id, request) in &plan.attempts {
            let member = dir
                .nodes
                .get(id)
                .context("reviewed connector missing; review again")?;
            pinned.insert(
                id.clone(),
                Child {
                    name: member.name.clone(),
                    key: member.signing_key,
                    request: *request,
                },
            );
        }
    }
    let before = if expected.is_some() {
        BTreeMap::new()
    } else {
        Cohort::update(home, &dir, |cache| Ok(attempts(&cache.children)))?
    };
    let inspection = discover(home, &dir, &pinned, progress, &bridge).await;
    dir = Directory::read(home, carrier).await?;
    ensure!(
        dir.scope == scope && expected_revision.is_none_or(|r| r == dir.revision),
        "target membership changed during web handoff inspection; review again"
    );
    let mut selected = Cohort::update(home, &dir, |cache| {
        let associated = inspection.apply(cache, &dir, &before);
        let children = cache.select(&dir, &pinned, &associated, expected.is_none())?;
        if let Some(plan) = expected {
            plan.check_current(&dir, Some(&children))?;
        }
        Ok(children)
    })?;
    let mut support_checked_at = None;
    let mut observations = BTreeMap::new();
    loop {
        let now = auth::now()?;
        let mut work = Vec::new();
        for (id, child) in &selected {
            if let Err("not_polled" | "pending" | "route_unconfirmed") =
                outcome(&dir, id, child, &observations, now)
            {
                work.push((id.clone(), Some(child.request)));
            }
        }
        if work.is_empty() || Instant::now() >= until {
            break;
        }
        if support_checked_at != Some(dir.revision) {
            progress.report("Checking permission to suspend the selected node…");
            check_support(home, carrier).await?;
            support_checked_at = Some(dir.revision);
        }
        if observations.is_empty() && expected.is_none() {
            progress.report("Requesting handoff of hosted web connectors…");
        } else {
            progress.report("Checking restored web connectors with the bridge…");
        }
        for reply in poll(home, carrier, work, until, &bridge).await {
            if let Some(request) = reply.request {
                let response = reply
                    .response
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| unavailable("bridge_unavailable"));
                observations.insert(reply.id, (request, response));
            }
        }
        progress.report("Checking the signed routes for web connectors…");
        dir = Directory::read(home, carrier).await?;
        ensure!(
            dir.scope == scope,
            "target membership changed during web handoff"
        );
        selected = Cohort::update(home, &dir, |cache| {
            let children = cache.select(&dir, &selected, &BTreeSet::new(), false)?;
            if let Some(plan) = expected {
                plan.check_current(&dir, Some(&children))?;
            }
            Ok(children)
        })?;
        let now = auth::now()?;
        if selected.iter().any(|(id, child)| {
            matches!(
                outcome(&dir, id, child, &observations, now),
                Err("pending" | "route_unconfirmed")
            )
        }) {
            progress.report("Waiting for connector handoff and route confirmation…");
            tokio::time::sleep_until(until.min(Instant::now() + Duration::from_secs(1))).await;
        }
    }
    let mut chats = if selected.is_empty() {
        None
    } else {
        known_chats(home).await.ok()
    };
    let now = auth::now()?;
    let mut plan = Plan {
        scope,
        request_id: request_id.into(),
        attempts: attempts(&selected),
        carrier: carrier.into(),
        carrier_name: dir.nodes[carrier].name.clone(),
        revision: dir.revision,
        // Waiting for another bridge response or reading chats must not add
        // lifetime to an earlier readiness observation in the same review.
        expires_at: review_started + gent_protocol::SUSPENSION_REVIEW_SECONDS,
        moved: vec![],
        recovery: vec![],
        unverified: inspection.unverified(&dir, &selected),
    };
    for (id, child) in &selected {
        let member = dir.nodes.get(id).filter(|m| m.signing_key == child.key);
        let name = member.map_or(&child.name, |m| &m.name).clone();
        let chats_known = chats.is_some();
        let chats = chats
            .as_mut()
            .and_then(|c| c.remove(id))
            .unwrap_or_default();
        match outcome(&dir, id, child, &observations, now) {
            Ok(ready) => plan.moved.push(Moved {
                id: id.clone(),
                name,
                chats,
                chats_known,
                host: ready.host.id.clone(),
                host_name: ready.host.name.clone(),
                epoch: ready.epoch,
                generation: ready.generation,
                expires_at: ready.expires_at,
            }),
            Err(code) => plan.recovery.push(Recovery {
                id: id.clone(),
                name,
                chats,
                chats_known,
                carrier: member.and_then(|m| m.hosted_by.clone()),
                carrier_name: member
                    .and_then(|m| m.hosted_by.as_ref())
                    .and_then(|id| dir.nodes.get(id))
                    .map(|host| host.name.clone()),
                reason: if code == "not_polled" {
                    "readiness_unknown"
                } else {
                    code
                }
                .into(),
            }),
        }
    }
    if let Some(deadline) = plan.moved.iter().map(|m| m.expires_at).min() {
        plan.expires_at = plan.expires_at.min(deadline);
    }
    Ok(plan)
}
