//! Persist the original hosted identities before asking any carrier to move them.
use super::*;
use crate::managed_file::Snapshot;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Scope {
    pub cluster: String,
    pub operator: String,
    pub carrier: String,
    pub signing_key: [u8; 32],
    pub interval: u64,
}

#[derive(Deserialize)]
pub(super) struct Member {
    pub id: String,
    pub name: String,
    pub hosted_by: Option<String>,
    pub signing_key: [u8; 32],
    pub transport_revision: u64,
    revision: u64,
    pub suspended: bool,
    pub messaging_enabled: bool,
}

pub(super) struct Directory {
    pub scope: Scope,
    pub revision: u64,
    pub nodes: BTreeMap<String, Member>,
}

impl Directory {
    pub async fn read(home: &Path, carrier: &str) -> Result<Self> {
        // Status and Nodes each read verified authority in a daemon transaction.
        // If a takeover lands between those reads, obtain a consistent revision.
        for _ in 0..3 {
            let status = owner(home, OwnerOp::Status).await?;
            ensure!(
                status["authority"]["mode"] == "peers",
                "suspension requires ordered configuration; run gent cluster upgrade"
            );
            ensure!(
                status["authority"]["fresh"] == true && status["messaging_enabled"] == true,
                "current active cluster membership required for suspension"
            );
            ensure!(
                status["can_set_release_channel"] == true,
                "cluster configuration authority required to suspend a node"
            );
            let revision = status["authority"]["revision"]
                .as_u64()
                .context("missing configuration revision")?;
            let cluster = status["cluster"]["id"]
                .as_str()
                .filter(|s| valid_id(s))
                .context("missing cluster identity")?;
            let operator = status["node"]["id"]
                .as_str()
                .filter(|s| valid_id(s))
                .context("missing operator node identity")?;
            ensure!(
                carrier != operator,
                "cannot suspend this node from itself; run the command on another active member"
            );
            let members: Vec<Member> =
                serde_json::from_value(owner(home, OwnerOp::Nodes).await?)
                    .context("update the local daemon to review signed web carrier routes")?;
            if !members.iter().all(|m| m.revision == revision) {
                continue;
            }
            let nodes: BTreeMap<_, _> = members.into_iter().map(|m| (m.id.clone(), m)).collect();
            let target = nodes
                .get(carrier)
                .context("suspension target is no longer enrolled")?;
            ensure!(!target.suspended, "node is already suspended");
            let scope = Scope {
                cluster: cluster.into(),
                operator: operator.into(),
                carrier: carrier.into(),
                signing_key: target.signing_key,
                interval: target.transport_revision,
            };
            return Ok(Self {
                scope,
                revision,
                nodes,
            });
        }
        anyhow::bail!("cluster membership changed during suspension review; retry")
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Child {
    pub name: String,
    pub key: [u8; 32],
    pub request: Uuid,
}

impl Child {
    pub fn deadline(&self) -> Result<u64> {
        ensure!(
            self.request.get_version_num() == 7,
            "invalid pending web handoff identifier"
        );
        let issued = self
            .request
            .get_timestamp()
            .context("missing web handoff issue time")?
            .to_unix()
            .0;
        Ok(issued + 300)
    }
}

pub(super) type Children = BTreeMap<String, Child>;

pub(super) fn attempts(children: &Children) -> BTreeMap<String, Uuid> {
    children
        .iter()
        .map(|(id, child)| (id.clone(), child.request))
        .collect()
}

// The private file caches bridge request IDs across commands. Membership in a
// particular review comes from its signed routes, inspection and scoped receipts.
#[derive(Serialize, Deserialize)]
pub(super) struct Cohort {
    scope: Scope,
    revision: u64,
    pub children: Children,
}

impl Cohort {
    pub fn select(
        &mut self,
        dir: &Directory,
        pinned: &Children,
        associated: &BTreeSet<String>,
        retry_expired: bool,
    ) -> Result<Children> {
        let now = auth::now()?;
        let mut selected = Children::new();
        for node in dir.nodes.values() {
            let Some(host) = &node.hosted_by else {
                continue;
            };
            if let Some(receipt) = pinned.get(&node.id).filter(|r| r.key == node.signing_key) {
                // A concurrent review may have retired its cache entry. This
                // review can still poll its own attempt, without restoring that entry.
                selected.insert(node.id.clone(), receipt.clone());
            } else if host == &dir.scope.carrier || associated.contains(&node.id) {
                let child = self
                    .children
                    .entry(node.id.clone())
                    .or_insert_with(|| Child {
                        name: node.name.clone(),
                        key: node.signing_key,
                        request: Uuid::now_v7(),
                    });
                if retry_expired && child.deadline()? <= now {
                    child.request = Uuid::now_v7();
                }
                selected.insert(node.id.clone(), child.clone());
            }
        }
        Ok(selected)
    }

    // Only the local cache update holds the lock. No daemon or bridge RPC runs inside it.
    pub fn update<T>(
        home: &Path,
        dir: &Directory,
        update: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let location = home.join("web-suspension");
        config::private_dir(&location)?;
        let name = format!("{}-{}", dir.scope.cluster, dir.scope.carrier);
        let _lock = managed_file::lock(&location.join(format!("{name}.lock")))?;
        let file = Snapshot::read(&location.join(format!("{name}.json")))?;
        file.private()?;
        let saved = file
            .text
            .as_deref()
            .map(serde_json::from_str::<Self>)
            .transpose()?;
        if let Some(saved) = &saved {
            ensure!(
                saved.revision <= dir.revision,
                "newer carrier review exists; retry with current membership"
            );
        }
        let mut cohort = saved
            .filter(|s| s.scope == dir.scope)
            .unwrap_or_else(|| Self {
                scope: dir.scope.clone(),
                revision: dir.revision,
                children: BTreeMap::new(),
            });
        // A changed route can still owe a handoff. A removed signing identity,
        // or one that is no longer hosted, cannot complete its old request.
        cohort.children.retain(|id, child| {
            dir.nodes
                .get(id)
                .is_some_and(|member| member.hosted_by.is_some() && member.signing_key == child.key)
        });
        let result = update(&mut cohort)?;
        cohort.revision = dir.revision;
        if !cohort.children.is_empty() || file.text.is_some() {
            file.write(&serde_json::to_string(&cohort)?)?;
        }
        Ok(result)
    }
}
