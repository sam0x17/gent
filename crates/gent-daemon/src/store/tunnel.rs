//! Tunnel authority stays on the destination. Cluster administration alone
//! cannot grant shell access. A local owner can name individual admin reviewers.
use super::*;
use crate::{
    sync::direct::tunnel::Pin,
    tunnel::{Action, Request as Local, Scope},
};
use iroh::EndpointId;
use tokio::sync::oneshot;
use uuid::Uuid;

pub(super) type Sessions = std::sync::Mutex<BTreeMap<Uuid, (Pin, oneshot::Sender<()>)>>;

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "
    CREATE TABLE IF NOT EXISTS tunnel_grants(
        scope TEXT NOT NULL, subject TEXT NOT NULL, source TEXT NOT NULL,
        signing_key BLOB NOT NULL, PRIMARY KEY(scope,subject));
    CREATE TABLE IF NOT EXISTS tunnel_requests(
        id TEXT PRIMARY KEY, chat TEXT UNIQUE NOT NULL, source TEXT NOT NULL,
        generation INTEGER NOT NULL, signing_key BLOB NOT NULL,
        expires INTEGER NOT NULL, denied INTEGER NOT NULL DEFAULT 0);
    ",
    )?;
    Ok(())
}

fn label(scope: Scope) -> &'static str {
    match scope {
        Scope::Human => "human",
        Scope::ChatNode => "chat_node",
        Scope::Chat => "chat",
        Scope::Reviewer => "reviewer",
    }
}

impl StoreSession<'_> {
    fn tunnel_key(&self, node: &str) -> Result<gent_crypto::PublicKey> {
        let member = self
            .state
            .state()
            .nodes
            .get(node)
            .context("unknown shell node")?;
        network::active_peer(&self.state, node, &member.signing_key, self.timestamp)?;
        Ok(member.signing_key)
    }

    fn tunnel_chat(&self, node: &str, id: Uuid) -> Result<crate::messages::Registration> {
        let chat = self.stored_registration(&id.to_string())?;
        self.verify_registration(&chat, node)?;
        ensure!(
            !chat.revoked && !gent_protocol::directory::service_provider(&chat.provider),
            "expected an active native chat"
        );
        Ok(chat)
    }

    fn tunnel_pin(&self, source: &str, node: &str, chat: Option<Uuid>) -> Result<Pin> {
        self.require_local_membership()?;
        self.tunnel_key(source)?;
        self.tunnel_key(node)?;
        ensure!(node != source, "select another native node for a shell");
        Ok(Pin {
            source: source.into(),
            node: node.into(),
            checkpoint: self.state.checkpoint().state_hash,
            chat: chat
                .map(|id| self.tunnel_chat(source, id).map(|c| (id, c.generation)))
                .transpose()?,
        })
    }

    fn granted(&self, scope: Scope, source: &str, subject: &str) -> Result<bool> {
        let key = self.tunnel_key(source)?;
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM tunnel_grants WHERE scope=?1
          AND (subject='*' OR (subject=?2 AND source=?3 AND signing_key=?4)))",
            params![label(scope), subject, source, key],
            |r| r.get(0),
        )?)
    }

    fn allowed(&self, pin: &Pin) -> Result<bool> {
        match pin.chat {
            None => self.granted(Scope::Human, &pin.source, &pin.source),
            Some((chat, _)) => Ok(self.granted(Scope::ChatNode, &pin.source, &pin.source)?
                || self.granted(Scope::Chat, &pin.source, &chat.to_string())?),
        }
    }

    fn grant(&self, scope: Scope, subject: &str, allow: bool) -> Result<()> {
        let kind = label(scope);
        if subject == "*" {
            ensure!(
                matches!(scope, Scope::Human | Scope::ChatNode),
                "select a specific chat or reviewer"
            );
            if scope == Scope::ChatNode {
                self.db
                    .execute("DELETE FROM tunnel_grants WHERE scope='chat'", [])?;
            }
            self.db
                .execute("DELETE FROM tunnel_grants WHERE scope=?1", [kind])?;
            if allow {
                self.db
                    .execute("INSERT INTO tunnel_grants VALUES(?1,'*','',X'')", [kind])?;
            }
            return Ok(());
        }
        let id = Uuid::parse_str(subject)?.to_string();
        ensure!(id == subject, "use a canonical ID");
        if !allow {
            self.db.execute(
                "DELETE FROM tunnel_grants WHERE scope=?1 AND subject=?2",
                params![kind, id],
            )?;
            return Ok(());
        }
        let node = match scope {
            Scope::Chat => {
                let node = self.get_agent(&id)?.node_id;
                self.tunnel_chat(&node, Uuid::parse_str(&id)?)?;
                node
            }
            Scope::Reviewer => {
                self.authorize_registration_admin(&id)?;
                id.clone()
            }
            _ => id.clone(),
        };
        ensure!(node != self.identity.node.id(), "choose a remote source");
        let key = self.tunnel_key(&node)?;
        let family = if scope == Scope::Chat {
            Scope::ChatNode
        } else {
            scope
        };
        ensure!(
            !self.granted(family, &node, &node)? || scope == Scope::Reviewer,
            "already covered by an existing grant"
        );
        ensure!(
            self.db
                .query_row("SELECT count(*) FROM tunnel_grants", [], |r| r
                    .get::<_, i64>(0))?
                < 256,
            "too many shell grants"
        );
        self.db.execute(
            "INSERT OR REPLACE INTO tunnel_grants VALUES(?1,?2,?3,?4)",
            params![kind, id, node, key],
        )?;
        Ok(())
    }

    fn tunnel_view(&self, local: bool) -> Result<Value> {
        let mut grants = Vec::new();
        let mut q = self
            .db
            .prepare("SELECT scope,subject,source FROM tunnel_grants ORDER BY scope,subject")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            grants.push(json!({"scope":row.get::<_,String>(0)?,"subject":row.get::<_,String>(1)?,"source":row.get::<_,String>(2)?}));
        }
        let mut requests = vec![];
        let mut q=self.db.prepare("SELECT id,chat,source,generation,signing_key,expires FROM tunnel_requests WHERE denied=0 AND expires>?1 ORDER BY expires")?;
        let mut rows = q.query([self.timestamp])?;
        while let Some(row) = rows.next()? {
            let source: String = row.get(2)?;
            let id = Uuid::parse_str(&row.get::<_, String>(1)?)?;
            let Ok(chat) = self.tunnel_chat(&source, id) else {
                continue;
            };
            if chat.generation != row.get::<_, u64>(3)?
                || self.tunnel_key(&source).ok() != Some(row.get(4)?)
            {
                continue;
            }
            requests.push(json!({"id":row.get::<_,String>(0)?,"chat":id,"source":source,"name":chat.name,"expires":row.get::<_,i64>(5)?}));
        }
        Ok(
            json!({"node":self.identity.node.id(),"local":local,"grants":grants,"requests":requests}),
        )
    }

    fn manage_tunnels(&self, source: &str, action: &Action) -> Result<Value> {
        let local = source == self.identity.node.id();
        if !local {
            self.authorize_registration_admin(source)?;
            ensure!(
                self.granted(Scope::Reviewer, source, source)?,
                "remote shell review is disabled"
            );
            ensure!(
                matches!(
                    action,
                    Action::Inspect {}
                        | Action::Decide { .. }
                        | Action::Disconnect { .. }
                        | Action::Set {
                            scope: Scope::Chat,
                            allow: false,
                            ..
                        }
                ),
                "only the destination can edit shell policy"
            );
        }
        match action {
            Action::Inspect {} | Action::Disconnect { .. } => (),
            Action::Disable {} => {
                self.db.execute("DELETE FROM tunnel_grants", [])?;
                self.db.execute("DELETE FROM tunnel_requests", [])?;
            }
            Action::Set {
                scope,
                subject,
                allow,
            } => {
                self.grant(*scope, subject, *allow)?;
                if *allow {
                    match scope {
                        Scope::Chat => self
                            .db
                            .execute("DELETE FROM tunnel_requests WHERE chat=?1", [subject])?,
                        Scope::ChatNode => self.db.execute(
                            "DELETE FROM tunnel_requests WHERE source=?1 OR ?1='*'",
                            [subject],
                        )?,
                        _ => 0,
                    };
                }
            }
            Action::Decide { request, approve } => {
                let request = request.to_string();
                let (id,node,generation,key):(String,String,u64,gent_crypto::PublicKey)=self.db.query_row(
                    "SELECT chat,source,generation,signing_key FROM tunnel_requests WHERE id=?1 AND expires>?2 AND denied=0",
                    params![request,self.timestamp],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
                ).optional()?.context("request expired or already decided")?;
                if *approve {
                    let chat = self.tunnel_chat(&node, Uuid::parse_str(&id)?)?;
                    ensure!(
                        chat.generation == generation && self.tunnel_key(&node)? == key,
                        "requester changed"
                    );
                    self.grant(Scope::Chat, &id, true)?;
                    self.db
                        .execute("DELETE FROM tunnel_requests WHERE id=?1", [request])?;
                } else {
                    self.db
                        .execute("UPDATE tunnel_requests SET denied=1 WHERE id=?1", [request])?;
                }
            }
            _ => anyhow::bail!("not a management operation"),
        }
        self.tunnel_view(local)
    }

    fn tunnel_access(&self, pin: &Pin, action: &Action) -> Result<Value> {
        if action.management() {
            ensure!(pin.chat.is_none(), "chat cannot manage shells");
            return self.manage_tunnels(&pin.source, action);
        }
        if matches!(action, Action::Private {}) {
            ensure!(pin.chat.is_some(), "private pipes require a native chat");
            ensure!(self.allowed(pin)?, "shell permission required");
            return Ok(
                json!({"state":"allowed","node_name":self.state.state().nodes[&pin.node].name}),
            );
        }
        if self.allowed(pin)? {
            if let Action::Open { rows, cols } = action {
                ensure!(
                    (1..=4096).contains(rows) && (1..=4096).contains(cols),
                    "invalid terminal size"
                );
            }
            return Ok(
                json!({"state":"allowed","node_name":self.state.state().nodes[&pin.node].name}),
            );
        }
        ensure!(!action.stream(), "shell permission required");
        if let Some((chat, generation)) = pin.chat {
            let key = self.tunnel_key(&pin.source)?;
            let chat = chat.to_string();
            let pending=self.db.query_row("SELECT id,denied FROM tunnel_requests WHERE chat=?1 AND source=?2 AND generation=?3 AND signing_key=?4 AND expires>?5",
                params![chat,pin.source,generation,key,self.timestamp],|r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?))).optional()?;
            if let Some((id, denied)) = pending {
                return Ok(json!({"state":if denied {"denied"} else {"pending"},"request":id}));
            }
            if matches!(action, Action::Request { .. }) {
                self.db.execute(
                    "DELETE FROM tunnel_requests WHERE expires<=?1 OR chat=?2",
                    params![self.timestamp, chat],
                )?;
                let (total, from_node): (i64, i64) = self.db.query_row(
                    "SELECT count(*),count(*) FILTER(WHERE source=?1) FROM tunnel_requests",
                    [&pin.source],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                ensure!(total < 64 && from_node < 8, "too many shell requests");
                let id = Uuid::new_v4();
                self.db.execute("INSERT INTO tunnel_requests(id,chat,source,generation,signing_key,expires) VALUES(?1,?2,?3,?4,?5,?6)",
                   params![id.to_string(),chat,pin.source,generation,key,self.timestamp+3600])?;
                return Ok(json!({"state":"pending","request":id}));
            }
        }
        Ok(json!({"state":"off"}))
    }
}

impl Store {
    // Session cancellation is independent of input, output and online checks.
    // Drop the sender under the same store lock that committed a revocation.
    fn update_sessions(&self, action: &Action, mut view: Value) -> Result<Value> {
        if !action.management() {
            return Ok(view);
        }
        let mut live = self.active_tunnels.lock().expect("shell sessions poisoned");
        live.retain(|id, (_, tx)| {
            !tx.is_closed()
                && !matches!(action, Action::Disable {})
                && !matches!(action, Action::Disconnect{session} if session==id)
        });
        if matches!(action, Action::Set { allow: false, .. }) {
            self.tunnel_session(false, |s| {
                live.retain(|_, (pin, _)| s.allowed(pin).unwrap_or(false));
                Ok(())
            })?;
        }
        view["sessions"]=json!(live.iter().map(|(id,(pin,_))|json!({"id":id,"source":pin.source,"chat":pin.chat.map(|c|c.0)})).collect::<Vec<_>>());
        Ok(view)
    }

    pub(crate) fn track_terminal(
        &self,
        endpoint: EndpointId,
        helper: bool,
        pin: Pin,
        action: Action,
    ) -> Result<oneshot::Receiver<()>> {
        ensure!(action.stream(), "expected a terminal");
        self.accept_tunnel(endpoint, helper, &pin, &action)?;
        let (tx, rx) = oneshot::channel();
        let mut live = self.active_tunnels.lock().expect("shell sessions poisoned");
        live.retain(|_, (_, tx)| !tx.is_closed());
        live.insert(Uuid::new_v4(), (pin, tx));
        Ok(rx)
    }

    fn tunnel_session<T>(
        &self,
        write: bool,
        f: impl FnOnce(&StoreSession<'_>) -> Result<T>,
    ) -> Result<T> {
        let tx = self.db.unchecked_transaction()?;
        let mut s = self.network_session(&tx, self.identity.state(&tx)?);
        s.timestamp = if write {
            requests::clock(&tx, now())?
        } else {
            requests::diagnostic_clock(&tx, now())?
        };
        let result = f(&s)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn local_tunnels(&self, req: &Local) -> Result<Value> {
        self.require_owner_credential(&req.credential)?;
        ensure!(
            !req.chat && req.action.management(),
            "choose a remote destination"
        );
        self.tunnel_session(!matches!(req.action, Action::Inspect { .. }), |s| {
            s.manage_tunnels(self.local_node_id(), &req.action)
        })
        .and_then(|v| self.update_sessions(&req.action, v))
    }

    pub(crate) fn tunnel_target(&self, req: &Local) -> Result<(Pin, direct::NativeTarget)> {
        if !req.chat {
            self.require_owner_credential(&req.credential)?
        }
        ensure!(
            matches!(self.direct_settings()?.direct, config::Direct::Auto),
            "Gent Shell requires direct transport on both nodes"
        );
        self.tunnel_session(false, |s| {
            let me = self.local_node_id();
            let chat = if req.chat {
                ensure!(!req.action.management(), "chat cannot manage shells");
                let who = s.registered_agent(me, &hash(&req.credential))?;
                Some(Uuid::parse_str(&who.id)?)
            } else {
                ensure!(
                    !matches!(req.action, Action::Request { .. }),
                    "only chats can request access"
                );
                if req.action.management() {
                    s.authorize_registration_admin(me)?
                }
                None
            };
            let selector = req.node.as_deref().context("missing destination")?;
            let nodes = &s.state.state().nodes;
            let node = if nodes.contains_key(selector) {
                selector
            } else {
                let mut matches = nodes.iter().filter(|(_, m)| m.name == selector);
                let id = matches.next().context("unknown shell node")?.0;
                ensure!(
                    matches.next().is_none(),
                    "ambiguous shell name, use node ID"
                );
                id
            };
            let pin = s.tunnel_pin(me, node, chat)?;
            Ok((
                pin,
                s.native_target(node)?
                    .context("destination has no direct address")?,
            ))
        })
    }

    fn with_tunnel_peer<T>(
        &self,
        endpoint: EndpointId,
        fresh: bool,
        pin: &Pin,
        write: bool,
        check: impl FnOnce(&StoreSession<'_>) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            matches!(self.direct_settings()?.direct, config::Direct::Auto),
            "direct transport disabled"
        );
        self.tunnel_session(write, |s| {
            let (source, _) = s
                .endpoint_binding(endpoint, fresh)?
                .context("unknown shell endpoint")?;
            ensure!(
                pin.source == source
                    && pin.node == self.local_node_id()
                    && s.native_target(&source)?
                        .is_some_and(|t| t.id() == endpoint)
                    && s.tunnel_pin(&source, &pin.node, pin.chat.map(|c| c.0))? == *pin,
                "shell identity changed"
            );
            check(s)
        })
    }

    pub(crate) fn accept_tunnel(
        &self,
        endpoint: EndpointId,
        helper: bool,
        pin: &Pin,
        action: &Action,
    ) -> Result<Value> {
        let write = matches!(
            action,
            Action::Request { .. } | Action::Decide { .. } | Action::Set { .. }
        );
        self.with_tunnel_peer(endpoint, !helper, pin, write, |s| {
            s.tunnel_access(pin, action)
        })
        .and_then(|v| self.update_sessions(action, v))
    }

    // A live authenticated stream no longer needs a dial address. It still
    // needs the same endpoint owner, membership, registration and grant.
    pub(crate) fn verify_active_terminal(&self, endpoint: EndpointId, pin: &Pin) -> Result<()> {
        self.with_tunnel_peer(endpoint, false, pin, false, |s| {
            ensure!(s.allowed(pin)?, "grant revoked");
            Ok(())
        })
    }
}
