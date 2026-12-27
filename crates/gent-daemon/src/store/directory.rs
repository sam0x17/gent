//! Directory metadata is separate from identity, replay records and message history.
use super::*;
use gent_protocol::directory::{Entry, NodeKind};

pub(super) fn node_kind(member: &gent_crypto::NodeMember) -> NodeKind {
    if member.hosted_by.is_some() {
        NodeKind::WebConnector
    } else {
        NodeKind::Native
    }
}

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS agent_activity(agent TEXT PRIMARY KEY REFERENCES agents(id),last_activity_at INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS directory_cleared(agent TEXT PRIMARY KEY REFERENCES agents(id));")?;
    Ok(())
}

pub(crate) fn remember_nodes(db: &Connection, state: &gent_crypto::ClusterState) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS directory_nodes(node TEXT PRIMARY KEY,name TEXT NOT NULL,revision INTEGER NOT NULL);")?;
    for (id, node) in &state.nodes {
        db.execute("INSERT INTO directory_nodes VALUES(?1,?2,?3) ON CONFLICT(node) DO UPDATE SET name=excluded.name,revision=excluded.revision WHERE excluded.revision>=directory_nodes.revision", params![id,node.name,state.revision])?;
    }
    Ok(())
}

pub(super) fn backfill_names(db: &Connection, state: &VerifiedState) -> Result<()> {
    let mut statement = db.prepare("SELECT state FROM authority_history ORDER BY revision")?;
    for row in statement.query_map([], |row| row.get::<_, Vec<u8>>(0))? {
        let signed = gent_crypto::SignedState::decode(&row?)?;
        signed.verified_checkpoint(state.anchor())?;
        remember_nodes(db, &signed.state)?;
    }
    remember_nodes(db, state.state())
}

impl StoreSession<'_> {
    fn directory_entry(&self, agent: Agent, owner_view: bool) -> Result<Entry> {
        let member = self.state.state().nodes.get(&agent.node_id);
        let node_name = match member {
            Some(member) => Some(member.name.clone()),
            None => self
                .db
                .query_row(
                    "SELECT name FROM directory_nodes WHERE node=?1",
                    [&agent.node_id],
                    |r| r.get(0),
                )
                .optional()?,
        };
        Ok(Entry {
            appearance: self.appearance(&agent.id)?,
            gent_volume: if owner_view {
                self.chat_volume(&agent)?
            } else {
                None
            },
            last_activity_at: self.activity(&agent.id)?,
            message_dates: if owner_view {
                self.message_dates(&agent.id)?
            } else {
                Default::default()
            },
            retired: agent.revoked || !self.state.state().nodes.contains_key(&agent.node_id),
            registration_generation: None,
            can_rename: false,
            rename_request: None,
            agent,
            node_name,
            node_kind: member.map(node_kind),
        })
    }

    pub(super) fn directory(&self, who: Option<&Agent>) -> Result<Vec<Entry>> {
        let mut entries = Vec::new();
        let rename_hosts = if who.is_none() && self.require_local_membership().is_ok() {
            self.rename_hosts()?
        } else {
            BTreeSet::new()
        };
        // A move uses SSH to reach the native source and does not depend on
        // a prior remote rename capability exchange. Keep rename eligibility
        // separate from the generation observed by an administrator.
        let migration_admin = who.is_none()
            && self.require_local_membership().is_ok()
            && self
                .authorize_registration_admin(self.identity.node.id())
                .is_ok();
        let mut inbox = if who.is_none() {
            self.inbox_volumes()?
        } else {
            BTreeMap::new()
        };
        for mut agent in self.all_agents()? {
            let mut published_generation = None;
            if self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM hosted_checkpoints WHERE node=?1)",
                [&agent.node_id],
                |r| r.get::<_, bool>(0),
            )? {
                let Some(registration) = self.published_registration(&agent.id, &agent.node_id)?
                else {
                    continue;
                };
                published_generation = Some(registration.generation);
                agent.name = registration.name;
                agent.provider = registration.provider;
                agent.revoked = registration.revoked;
            }
            if who.is_some_and(|who| {
                gent_protocol::directory::service_provider(&agent.provider)
                    || !self.config.policy.visible(who, &agent)
            }) {
                continue;
            }
            let cleared: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM directory_cleared WHERE agent=?1)",
                [&agent.id],
                |r| r.get(0),
            )?;
            if !cleared {
                let mut entry = self.directory_entry(agent, who.is_none())?;
                if let Some(posts) = inbox.remove(&entry.agent.id) {
                    let v = entry.gent_volume.get_or_insert_default();
                    v.latest = v.latest.max(posts.latest);
                    v.day += posts.day;
                    v.week += posts.week;
                    v.month += posts.month;
                    v.total += posts.total;
                }
                if who.is_none() {
                    entry.rename_request = self.latest_rename(&entry.agent.id)?;
                }
                let rename = self
                    .state
                    .transport_host(&entry.agent.node_id)
                    .is_ok_and(|host| rename_hosts.contains(host));
                let native = entry.node_kind == Some(NodeKind::Native);
                if !entry.retired && (rename || (migration_admin && native)) {
                    let generation = match published_generation {
                        Some(generation) => generation,
                        None => self.registration_generation(&entry.agent)?,
                    };
                    entry.registration_generation = Some(generation);
                    entry.can_rename =
                        rename && generation < gent_protocol::MAX_REGISTRATION_GENERATION - 1;
                }
                entries.push(entry);
            }
        }
        entries.sort_by(|a, b| {
            b.last_activity_at
                .cmp(&a.last_activity_at)
                .then_with(|| a.agent.id.cmp(&b.agent.id))
        });
        Ok(entries)
    }

    pub(super) fn resolve_agent(
        &self,
        who: Option<&Agent>,
        name: &str,
        node: Option<&str>,
        provider: Option<&str>,
    ) -> Result<Value> {
        config::label(name)?;
        Ok(serde_json::to_value(gent_protocol::directory::resolve(
            self.directory(who)?,
            name,
            node,
            provider,
        ))?)
    }

    pub(super) fn clear_retired_agents(&self, dry_run: bool) -> Result<Value> {
        let entries = self.directory(None)?;
        let retired: Vec<_> = entries.iter().filter(|entry| entry.retired).collect();
        if !dry_run {
            for entry in &retired {
                self.db.execute(
                    "INSERT OR IGNORE INTO directory_cleared VALUES(?1)",
                    [&entry.agent.id],
                )?;
            }
        }
        Ok(
            json!({"cleared":if dry_run {0} else {retired.len()},"eligible":retired.len(),"dry_run":dry_run,"scope":"local_directory","history_preserved":true}),
        )
    }

    pub(super) fn activity(&self, id: &str) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "SELECT last_activity_at FROM agent_activity WHERE agent=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub(super) fn save_activity(&self, id: &str, timestamp: i64) -> Result<bool> {
        ensure!(
            timestamp > 0 && timestamp <= self.timestamp.saturating_add(60),
            "invalid conversation activity timestamp"
        );
        Ok(self.db.execute("INSERT INTO agent_activity VALUES(?1,?2) ON CONFLICT(agent) DO UPDATE SET last_activity_at=excluded.last_activity_at WHERE excluded.last_activity_at>agent_activity.last_activity_at",params![id,timestamp])? > 0)
    }

    pub(super) fn observe_activity(
        &self,
        id: &str,
        timestamp: i64,
        native: Option<i64>,
    ) -> Result<Value> {
        let agent = self.get_agent(id)?;
        ensure!(
            self.local_node(&agent.node_id) && !agent.revoked,
            "activity requires an active local chat"
        );
        let mut changed = self.save_activity(id, timestamp)?;
        if let Some(date) = native {
            ensure!(
                date > 0 && date <= self.timestamp.saturating_add(60),
                "invalid native message date"
            );
            changed |= self.save_message_date(id, "native", date)?;
        }
        if changed {
            self.announce_activity(id)?;
        }
        Ok(json!({"last_activity_at":self.activity(id)?}))
    }
}
