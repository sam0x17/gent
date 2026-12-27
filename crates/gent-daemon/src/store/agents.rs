//! Registration labels use the hosting node's existing ordered generations.
//! Renaming never replaces credentials, identity, policy or conversation state.
use super::*;
use gent_protocol::MAX_REGISTRATION_GENERATION;

impl StoreSession<'_> {
    /// A node-local service sends through the same permission and delivery path as a chat.
    pub(super) fn service_agent(&mut self, key: &str, name: &str, provider: &str) -> Result<Agent> {
        let node = self.identity.node.id().to_owned();
        self.db.execute(
            "INSERT OR IGNORE INTO metadata VALUES(?1,lower(hex(randomblob(32))))",
            [key],
        )?;
        let credential: String =
            self.db
                .query_row("SELECT value FROM metadata WHERE key=?1", [key], |row| {
                    row.get(0)
                })?;
        let registered = self.agent(
            &node,
            &credential,
            AgentOp::Register {
                name: name.into(),
                provider: provider.into(),
            },
            files::ExportStep::Reserve,
        )?;
        self.get_agent(
            registered["agent"]["id"]
                .as_str()
                .context("service registration unavailable")?,
        )
    }

    pub(super) fn visible_agents(&self, who: &Agent) -> Result<Value> {
        Ok(serde_json::to_value(self.directory(Some(who))?)?)
    }

    pub(super) fn registration_generation(&self, agent: &Agent) -> Result<u64> {
        let saved: Option<u64> = self
            .db
            .query_row(
                "SELECT generation FROM network_origins WHERE agent=?1",
                [&agent.id],
                |r| r.get(0),
            )
            .optional()?;
        // Legacy local registrations acquire generation one when first
        // announced. Reading their labels must not require a signing key.
        let generation = match saved {
            Some(generation) => generation,
            None if self.local_node(&agent.node_id) => 1,
            None => anyhow::bail!("missing remote registration generation"),
        };
        ensure!(
            (1..=MAX_REGISTRATION_GENERATION).contains(&generation),
            "invalid registration generation"
        );
        Ok(generation)
    }

    pub(super) fn agent_details(&self, id: &str) -> Result<Value> {
        let agent = self.get_agent(id)?;
        let generation = self.registration_generation(&agent)?;
        let mut details = serde_json::to_value(agent)?;
        details["registration_generation"] = json!(generation);
        self.add_appearance(id, &mut details)?;
        Ok(details)
    }

    pub(super) fn agent_identity(&self, id: &str) -> Result<Value> {
        let agent = self.get_agent(id)?;
        let generation = self.registration_generation(&agent)?;
        let member = self
            .state
            .state()
            .nodes
            .get(&agent.node_id)
            .context("chat node unavailable")?;
        let enabled = self.state.may_exchange_data(&agent.node_id);
        let transport = self.identity.node.id();
        let mut value = json!({"agent":agent, "registration_generation":generation,
            "cluster_id":self.config.cluster.id, "node_name":member.name, "node_suspended":member.suspended,
            "node_kind":directory::node_kind(member), "messaging_enabled":enabled,
            "transport_node":transport, "transport_node_name":self.state.state().nodes.get(transport).map(|n| &n.name),
            "delivery":"host_dependent", "remote_ready":self.remote_ready()?});
        self.add_appearance(id, &mut value["agent"])?;
        if enabled {
            value["inbox_delivery"] = self.inbox_delivery(id)?;
        }
        Ok(value)
    }

    pub(super) fn authorize_registration_admin(&self, origin: &str) -> Result<()> {
        let member = self
            .state
            .state()
            .nodes
            .get(origin)
            .context("unknown requesting node")?;
        self.state
            .authorize_node(origin, &member.signing_key, self.timestamp as u64)?;
        ensure!(
            self.state.may_exchange_data(origin),
            "requesting node is suspended"
        );
        ensure!(
            member.may_configure()
                || if origin == self.identity.node.id() {
                    // The founder has no configuration-stream grant addressed to itself.
                    self.identity.signing_owner(self.db).is_ok()
                } else {
                    self.configuration_writer().is_ok_and(|id| id == origin)
                },
            "remote registration changes require cluster administration"
        );
        Ok(())
    }

    pub(super) fn unregister_local(&self, id: &str, generation: u64) -> Result<()> {
        let agent = self.get_agent(id)?;
        ensure!(
            self.state.may_exchange_data(&agent.node_id),
            "chat node is suspended"
        );
        self.ensure_local_origin(id)?;
        if agent.revoked {
            return Ok(());
        }
        ensure!(
            generation == self.registration_generation(&agent)?
                && generation < MAX_REGISTRATION_GENERATION,
            "registration changed; refresh Chats before unregistering"
        );
        self.db
            .execute("UPDATE agents SET revoked=1 WHERE id=?1", [id])?;
        self.db.execute(
            "UPDATE network_origins SET generation=generation+1 WHERE agent=?1",
            [id],
        )?;
        self.announce(id)
    }

    pub(super) fn request_unregister(&self, id: &str) -> Result<Value> {
        let agent = self.get_agent(id)?;
        if agent.revoked {
            return Ok(json!({"revoked":true}));
        }
        let generation = self.registration_generation(&agent)?;
        let host = self.state.transport_host(&agent.node_id)?;
        if self.local_node(&agent.node_id) {
            self.unregister_local(id, generation)?;
            return Ok(json!({"revoked":true}));
        }
        self.authorize_registration_admin(self.identity.node.id())?;
        let event = gent_crypto::scoped_id(
            b"gent/unregister-chat/v1\0",
            &[host.as_bytes(), id.as_bytes(), &generation.to_be_bytes()],
        );
        self.queue(
            host,
            event,
            crate::messages::Event::UnregisterChat {
                agent: uuid::Uuid::parse_str(id)?,
                generation,
            },
            None,
        )?;
        Ok(json!({"state":"queued","node_id":host}))
    }

    pub(super) fn rename_agent(&self, id: &str, name: &str, expected: u64) -> Result<()> {
        ensure!(
            self.state.may_exchange_data(&self.get_agent(id)?.node_id),
            "chat node is suspended"
        );
        config::label(name)?;
        ensure!(
            (1..MAX_REGISTRATION_GENERATION).contains(&expected),
            "invalid expected registration generation"
        );
        self.state.authorize_node(
            self.identity.node.id(),
            &self.identity.node.public_key(),
            self.timestamp as u64,
        )?;
        let agent = self.get_agent(id)?;
        ensure!(
            self.local_node(&agent.node_id),
            "rename on the chat's hosting node, or use gent_rename in that conversation"
        );
        ensure!(!agent.revoked, "registration revoked");
        let generation = self.registration_generation(&agent)?;
        if generation != expected {
            // An uncertain reply may be retried exactly, but cannot undo a
            // later rename, including a change away from and back to this name.
            ensure!(
                generation == expected + 1 && agent.name == name,
                "registration changed; inspect its current name and generation before renaming"
            );
            return Ok(());
        }
        if agent.name == name {
            return Ok(());
        }
        // Reserve the final valid generation for revocation.
        ensure!(
            generation < MAX_REGISTRATION_GENERATION - 1,
            "registration generation exhausted"
        );
        self.ensure_local_origin(id)?;
        self.db
            .execute("UPDATE agents SET name=?1 WHERE id=?2", params![name, id])?;
        self.db.execute(
            "UPDATE network_origins SET generation=generation+1 WHERE agent=?1",
            [id],
        )?;
        // In particular, a legacy certificate from a retired owner epoch must
        // not turn a label edit into an invalid record blocking the peer stream.
        self.verify_registration(&self.registration(id)?, &agent.node_id)?;
        // Publication and both local updates share the enclosing transaction.
        self.announce(id)
    }
}

impl Store {
    /// No heartbeat, queue preparation or projection on an unconfirmed identity
    /// probe. Expired carrier grants cannot authorize data through this path.
    pub(crate) fn identity_metadata(&self, request: &Request) -> Result<Value> {
        let tx = self.db.unchecked_transaction()?;
        let mut s = self.network_session(&tx, self.identity.state(&tx)?);
        s.timestamp = requests::diagnostic_clock(&tx, now())?;
        let (node, credential) = match request {
            Request::Agent {
                credential,
                action: AgentOp::Identity,
            } => {
                s.state.authorize_node(
                    self.local_node_id(),
                    &self.identity.node.public_key(),
                    s.timestamp as u64,
                )?;
                (self.local_node_id(), credential)
            }
            Request::HostedAgent {
                node_id,
                gateway_credential,
                credential,
                action: AgentOp::Identity,
                ..
            } => {
                s.check_hosted(node_id, gateway_credential)?;
                (node_id.as_str(), credential)
            }
            _ => anyhow::bail!("expected identity request"),
        };
        ensure!(
            credential.len() == 64 && credential.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid registration credential"
        );
        let agent = s.registered_agent(node, &hash(credential))?;
        let member = s
            .state
            .state()
            .nodes
            .get(node)
            .context("chat node unavailable")?;
        Ok(
            json!({"agent":{"id":agent.id,"node_id":agent.node_id,"name":agent.name,"provider":agent.provider},
            "cluster_id":s.state.anchor().cluster_id, "node_name":member.name,
            "transport_node":self.local_node_id(), "local_revision":s.state.checkpoint().revision,
            "local_node_suspended":member.suspended, "node_suspended":member.suspended.then_some(true),
            "messaging_enabled":false, "messaging_admission":"unconfirmed"}),
        )
    }
}
