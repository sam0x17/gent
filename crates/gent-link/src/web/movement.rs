//! Operator-directed movement of one portable connector and all of its registrations.
use super::{
    failover::client::Client,
    suspension::{self, Chat, Progress},
    *,
};
use crate::display::visible;
use gent_protocol::web_failover::{Control, Handoff};
use serde::Serialize;
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

#[cfg(test)]
mod tests;

const MAX_ADMISSION_RETRIES: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Member {
    pub id: String,
    pub name: String,
    #[serde(skip)]
    key: [u8; 32],
}

impl Member {
    fn read(row: &Value) -> Result<Self> {
        Ok(Self {
            id: row["id"].as_str().context("missing node ID")?.into(),
            name: row["name"].as_str().context("missing node name")?.into(),
            key: serde_json::from_value(row["signing_key"].clone())?,
        })
    }

    fn pinned<'a>(&self, rows: &'a [Value]) -> Result<&'a Value> {
        let row = rows
            .iter()
            .find(|row| row["id"] == self.id)
            .context("a reviewed node left the cluster during the move")?;
        ensure!(
            Self::read(row)?.key == self.key,
            "a reviewed signing key changed during the move"
        );
        Ok(row)
    }

    fn label(&self) -> String {
        format!("{} ({})", visible(&self.name), self.id)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Preview {
    pub connector: Member,
    pub host: Member,
    pub destinations: Vec<Member>,
    pub chats: Vec<Chat>,
    #[serde(skip)]
    cluster: String,
    #[serde(skip)]
    revision: u64,
}

fn eligible(row: &Value) -> bool {
    row["hosted_by"].is_null()
        && row["can_configure"] == true
        && row["suspended"] == false
        && row["messaging_enabled"] == true
}

pub(crate) async fn preview(home: &Path, selector: &str, revision: Option<u64>) -> Result<Preview> {
    let config = node_home::inspect(home)?;
    ensure!(
        config.service.is_some(),
        "manual moves require a service cluster with portable web connectors"
    );
    let status = owner(home, OwnerOp::Status).await?;
    ensure!(
        status["authority"]["mode"] == "peers"
            && status["authority"]["fresh"] == true
            && status["can_set_release_channel"] == true
            && status["messaging_enabled"] == true,
        "current cluster configuration authority is required to move a connector"
    );
    let directory = owner(home, OwnerOp::Nodes).await?;
    let row = management::resolve(&directory, selector)?.context("unknown web connector")?;
    let observed = row["revision"]
        .as_u64()
        .context("missing signed revision")?;
    ensure!(
        status["authority"]["revision"] == observed && revision.is_none_or(|r| r == observed),
        "cluster membership changed; refresh Nodes and review the move again"
    );
    ensure!(
        row["suspended"] == false && row["messaging_enabled"] == true,
        "the connector or its host is suspended"
    );
    let connector = Member::read(row)?;
    let host_id = row["hosted_by"]
        .as_str()
        .context("connector has no signed host")?;
    let host = Member::read(
        crate::node::find_member(&directory, host_id)?.context("connector host is not enrolled")?,
    )?;
    let mut destinations = directory
        .as_array()
        .context("invalid node directory")?
        .iter()
        .filter(|n| n["id"] != host.id && eligible(n))
        .map(Member::read)
        .collect::<Result<Vec<_>>>()?;
    destinations.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    let chats = suspension::known_chats(home)
        .await?
        .remove(&connector.id)
        .unwrap_or_default();
    Ok(Preview {
        connector,
        host,
        destinations,
        chats,
        cluster: config.cluster.id,
        revision: observed,
    })
}

fn chat_list(chats: &[Chat]) -> String {
    if chats.is_empty() {
        return "No registered chats.".into();
    }
    chats
        .iter()
        .map(|c| format!("  {} ({})", visible(&c.name), c.id))
        .collect::<Vec<_>>()
        .join("\n")
}

impl Preview {
    fn assigned_to(&self, nodes: &Value, target: &Member) -> Result<bool> {
        let rows = nodes.as_array().context("invalid node directory")?;
        let web = self.connector.pinned(rows)?;
        let dest = target.pinned(rows)?;
        self.host.pinned(rows)?;
        ensure!(
            eligible(dest) && web["messaging_enabled"] == true,
            "connector or destination membership changed during the move"
        );
        ensure!(
            web["hosted_by"] == self.host.id || web["hosted_by"] == target.id,
            "connector was assigned to a different destination"
        );
        Ok(web["hosted_by"] == target.id)
    }

    fn destination(&self, selector: &str) -> Result<&Member> {
        let members = || self.destinations.iter().chain(std::iter::once(&self.host));
        if let Some(node) = members().find(|n| n.id == selector) {
            return Ok(node);
        }
        let mut matches = members().filter(|n| n.name == selector);
        let node = matches.next().context("destination must be an enrolled, active native admin node; list eligible destinations with gent node web move CONNECTOR")?;
        ensure!(
            matches.next().is_none(),
            "ambiguous destination name; choose its node ID"
        );
        Ok(node)
    }

    fn describe(&self) -> String {
        let targets = if self.destinations.is_empty() {
            "No eligible destinations.".into()
        } else {
            self.destinations
                .iter()
                .map(Member::label)
                .collect::<Vec<_>>()
                .join("\n")
        };
        format!(
            "{} is hosted by {}.\nRegistered chats\n{}\nDestinations\n{}",
            self.connector.label(),
            self.host.label(),
            chat_list(&self.chats),
            targets
        )
    }
}

pub(crate) async fn cli(home: &Path, name: &str, to: Option<&str>, request: &str) -> Result<Value> {
    let plan = preview(home, name, None).await?;
    match to {
        None => Ok(json!({"state":"preview","web_move":plan,"web_handoff_notice":plan.describe()})),
        Some(to) => {
            let target = plan.destination(to)?;
            apply(
                home,
                &plan,
                &target.id,
                Uuid::parse_str(request)?,
                &Progress::default(),
            )
            .await
        }
    }
}

pub(crate) async fn apply(
    home: &Path,
    reviewed: &Preview,
    destination: &str,
    request: Uuid,
    progress: &Progress,
) -> Result<Value> {
    let target = reviewed.destination(destination)?;
    ensure!(
        request.get_version_num() == 7,
        "web moves require a UUIDv7 request ID"
    );
    let issued = request
        .get_timestamp()
        .context("missing move timestamp")?
        .to_unix()
        .0;
    let now = auth::now()?;
    ensure!(
        issued <= now + 5 && now < issued + 300,
        "this move request expired or its clock is ahead; check Nodes before requesting a new move"
    );
    progress.report("Checking the connector, destination and registered chats…");
    let fresh = preview(home, &reviewed.connector.id, Some(reviewed.revision)).await?;
    ensure!(
        fresh == *reviewed,
        "the connector, destination or registered chats changed; review the move again"
    );
    let client = Client::new(home, &reviewed.connector.id)?;
    let movement = Move {
        reviewed,
        target,
        request,
        deadline: issued + 300,
    };
    let until = Instant::now() + Duration::from_secs(75);
    let operation_label = format!("{} on {}", reviewed.connector.label(), target.label());
    progress.report(&format!(
        "Checking whether {} is ready to host {}…",
        visible(&target.name),
        visible(&reviewed.connector.name)
    ));
    let inspect = async {
        let outcome = movement
            .poll(
                progress,
                Duration::from_secs(1),
                |operation| {
                    let client = &client;
                    async move { client.call(&operation).await }
                },
                || async {
                    ensure!(
                        node_home::inspect(home)?.cluster.id == reviewed.cluster,
                        "cluster changed during the move"
                    );
                    owner(home, OwnerOp::Nodes).await
                },
            )
            .await?;
        let receipt = match outcome {
            Outcome::AlreadyHosted => json!({
                "state": "already_hosted", "request_id": request, "connector": reviewed.connector,
                "host": target, "chats": reviewed.chats,
                "web_handoff_notice": format!("{} is already assigned to {}.\nRegistered chats\n{}",
                    reviewed.connector.label(), target.label(), chat_list(&reviewed.chats)),
            }),
            Outcome::Ready { epoch, generation } => {
                let chats = suspension::known_chats(home)
                    .await?
                    .remove(&reviewed.connector.id)
                    .unwrap_or_default();
                json!({
                    "state": "ready", "request_id": request, "connector": reviewed.connector,
                    "host": target, "epoch": epoch, "generation": generation, "chats": chats,
                    "web_handoff_notice": format!("Verified {operation_label}.\nRegistered chats\n{}", chat_list(&chats)),
                })
            }
        };
        Ok::<_, anyhow::Error>(receipt)
    };
    match timeout_at(until, inspect).await {
        Ok(Ok(receipt)) => Ok(receipt),
        Ok(Err(error)) => anyhow::bail!(
            "Move of {operation_label} could not be confirmed. {error:#}\nRequest {request}."
        ),
        Err(_) => anyhow::bail!(
            "Still waiting for {operation_label}. Check Nodes and retry the same move with --request-id {request}."
        ),
    }
}

struct Move<'a> {
    reviewed: &'a Preview,
    target: &'a Member,
    request: Uuid,
    deadline: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    AlreadyHosted,
    Ready { epoch: u64, generation: u64 },
}

impl Move<'_> {
    async fn poll<Call, Nodes>(
        &self,
        progress: &Progress,
        interval: Duration,
        mut call: impl FnMut(Control) -> Call,
        mut nodes: impl FnMut() -> Nodes,
    ) -> Result<Outcome>
    where
        Call: Future<Output = Result<(u16, Vec<u8>)>>,
        Nodes: Future<Output = Result<Value>>,
    {
        let operation = || Control::MoveConnector {
            carrier: self.reviewed.host.id.clone(),
            target: self.target.id.clone(),
            request_id: self.request.to_string(),
        };
        let same_host = self.target.id == self.reviewed.host.id;
        let waiting = format!(
            "Waiting for {} to restore {}…",
            visible(&self.target.name),
            visible(&self.reviewed.connector.name)
        );
        let mut accepted = false;
        let mut admission_retries = 0;
        loop {
            let (status, bytes) = match call(operation()).await {
                Err(error) if error.is::<failover::client::TransportUnavailable>() => {
                    progress.report("Reconnecting to the bridge…");
                    tokio::time::sleep(interval).await;
                    continue;
                }
                response => response?,
            };
            match status {
                200 => {}
                // The signed route change can advance the bridge's required head
                // between signing and admission. Each Client::call signs anew.
                403 if accepted && admission_retries < MAX_ADMISSION_RETRIES => {
                    admission_retries += 1;
                    progress.report("Rechecking cluster membership before retrying…");
                    tokio::time::sleep(interval).await;
                    // Either reviewed host is possible here. Even a signed change
                    // to the target still needs a fresh matching Ready receipt.
                    self.reviewed.assigned_to(&nodes().await?, self.target)?;
                    ensure!(auth::now()? < self.deadline, "The handoff expired.");
                    continue;
                }
                408 | 429 | 502..=504 => {
                    tokio::time::sleep(interval).await;
                    continue;
                }
                400 => anyhow::bail!(
                    "the bridge rejected the move request; check that the bridge supports manual moves"
                ),
                _ => anyhow::bail!("the bridge rejected the move request (HTTP {status})"),
            }
            match serde_json::from_slice::<Handoff>(&bytes)? {
                Handoff::Pending { .. } => progress.report(&waiting),
                Handoff::Unavailable { reason }
                    if same_host && !accepted && reason == "no_matching_move" =>
                {
                    ensure!(
                        self.reviewed.assigned_to(&nodes().await?, self.target)?,
                        "the connector's host changed; refresh Nodes"
                    );
                    return Ok(Outcome::AlreadyHosted);
                }
                Handoff::Unavailable { reason } => {
                    let detail = match reason.as_str() {
                        "no_standby" => "The selected destination has no ready standby.",
                        "unseeded" => "The connector has no usable checkpoint.",
                        "handoff_in_progress" => "Another move is in progress.",
                        "carrier_changed" => "The connector’s host changed. Refresh Nodes.",
                        "expired" => "The handoff expired.",
                        "revoked" => "The connector was revoked.",
                        "replacement_unavailable" => {
                            "The selected destination has not confirmed restoration."
                        }
                        _ => "The bridge could not confirm the handoff.",
                    };
                    anyhow::bail!("{detail}");
                }
                Handoff::Ready {
                    host,
                    epoch,
                    generation,
                    expires_at,
                } => {
                    ensure!(
                        host == self.target.id
                            && (1..(1 << 53)).contains(&epoch)
                            && (1..(1 << 53)).contains(&generation)
                            && expires_at <= self.deadline,
                        "the bridge returned an invalid handoff receipt"
                    );
                    progress.report(
                        "Verifying the restored connector against the signed host assignment…",
                    );
                    if self.reviewed.assigned_to(&nodes().await?, self.target)?
                        && auth::now()? < expires_at
                    {
                        return Ok(Outcome::Ready { epoch, generation });
                    }
                }
            }
            accepted = true;
            tokio::time::sleep(interval).await;
        }
    }
}
