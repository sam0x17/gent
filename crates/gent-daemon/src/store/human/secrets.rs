//! History carries a signed, value-free card. The sealed answer travels
//! directly to the requesting node, never in an Inbox replication batch.
use super::*;
mod viewer;
use crate::messages::{Event, wire::SECRET_ENTRY_CAPABILITY};
use gent_crypto::secret_transfer::verify_entry_card;
use gent_protocol::secret_handoff::{
    ENTRY_LIFETIME_SECONDS, EntryAction, EntryCard, EntryState, Ready, valid_purpose,
};
use gent_protocol::secret_handoff::{PrivateKind, PrivateRoute};

pub(super) fn entry_id(chat: &str, request: &str) -> Result<String> {
    Ok(gent_crypto::scoped_id(
        b"gent/inbox-secret/v1\0",
        &[
            Uuid::parse_str(chat)?.as_bytes(),
            Uuid::parse_str(request)?.as_bytes(),
        ],
    )
    .to_string())
}

fn expires(ready: &Ready) -> Result<i64> {
    Ok(requests::issued(&ready.request_id).context(UNAVAILABLE)? + ENTRY_LIFETIME_SECONDS as i64)
}

fn pending(state: EntryState) -> bool {
    matches!(state, EntryState::Pending | EntryState::Entering)
}

fn fingerprint(signed: &str, inline: bool, pipe: bool) -> String {
    let prefix = if pipe {
        "secret:pipe:"
    } else if inline {
        "secret:inline:"
    } else {
        "secret:"
    };
    format!("{prefix}{}", hash(signed))
}

fn caption(card: &EntryCard) -> String {
    let label = match card.state {
        EntryState::Pending if card.route.as_ref().is_some_and(PrivateRoute::viewer) => {
            "•••••••• · View privately in Gent Desktop"
        }
        EntryState::Installed if card.route.as_ref().is_some_and(PrivateRoute::viewer) => {
            "•••••••• · Sent to private viewer"
        }
        EntryState::Installed if card.route.is_some() => "•••••••• · Command completed",
        EntryState::Pending => "Use private entry only. Never send the value in chat.",
        EntryState::Entering => "Private entry in progress",
        EntryState::Installed => "•••••••• · Saved privately",
        EntryState::Sent => "•••••••• · Encrypted transfer sent",
        EntryState::Cancelled => "Cancelled",
        EntryState::Failed => "Failed",
        EntryState::Expired => "Expired",
    };
    format!("Gent Secrets · {}\n{label}", card.ready.purpose)
}

impl Entry {
    pub(super) fn private_entry(&self) -> bool {
        self.card.is_some() || self.fingerprint.starts_with("secret:")
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Response {
    id: String,
    binding: String,
    armor: String,
}

impl StoreSession<'_> {
    pub(super) fn verify_card(&self, e: &Entry) -> Result<EntryCard> {
        let signed = e
            .card
            .as_ref()
            .filter(|s| s.len() <= 12000)
            .context(UNAVAILABLE)?;
        let card = verify_entry_card(&STANDARD.decode(signed)?, &self.state)?;
        let ready = &card.ready;
        ensure!(
            card.inbox == self.human_scope()
                && ready.cluster_id == self.config.cluster.id
                && ready.collector.chat_id == e.chat
                && ready.collector.chat_name == e.name
                && e.id == entry_id(&e.chat, &ready.request_id)?
                && e.id == e.thread
                && !e.user
                && !e.deleted
                && e.submission.is_none()
                && e.question == (card.state == EntryState::Pending)
                && e.text == caption(&card)
                && e.fields.is_empty()
                && e.attachments.is_empty()
                && e.reply_to.is_none()
                && e.at == requests::issued(&ready.request_id).context(UNAVAILABLE)?
                && card
                    .prompt
                    .as_ref()
                    .is_none_or(|p| card.state == EntryState::Pending && p.valid())
                && e.fingerprint
                    == fingerprint(signed, card.prompt.is_some(), card.route.is_some()),
            UNAVAILABLE
        );
        Ok(card)
    }

    fn check_destination(&self, ready: &Ready, route: Option<&PrivateRoute>) -> Result<()> {
        if let Some(r) = route {
            let node = self
                .state
                .state()
                .nodes
                .get(&r.node_id)
                .context(UNAVAILABLE)?;
            ensure!(
                ready.collector == ready.recipient
                    && node.name == r.node_name
                    && node.hosted_by.is_none()
                    && self.state.may_exchange_data(&r.node_id)
                    && if r.kind == PrivateKind::Show {
                        r.node_id == ready.collector.node_id && r.program.is_none()
                    } else {
                        r.node_id != ready.collector.node_id
                            && r.program.as_ref().is_some_and(|p| {
                                crate::tunnel::private::valid_command(std::slice::from_ref(p))
                            })
                    },
                UNAVAILABLE
            );
        }
        ensure!(
            self.can_replicate(&ready.collector.node_id)
                && ready.cluster_id == self.config.cluster.id
                && ready.collector
                    == self.secret_endpoint(&self.get_agent(&ready.collector.chat_id)?)?
                && ready.recipient
                    == self.secret_endpoint(&self.get_agent(&ready.recipient.chat_id)?)?
                && valid_purpose(&ready.purpose)
                && ready.public_key.len() <= 128
                && if route.is_some_and(PrivateRoute::viewer) {
                    ready.public_key.is_empty()
                } else {
                    ready.public_key.parse::<age::x25519::Recipient>().is_ok()
                },
            UNAVAILABLE
        );
        requests::admit(&ready.request_id, self.timestamp)?;
        ensure!(self.timestamp < expires(ready)?, "secret request expired");
        Ok(())
    }

    fn write_card(&self, mut e: Box<Entry>, card: EntryCard) -> Result<()> {
        e.text = caption(&card);
        e.question = card.state == EntryState::Pending;
        let inline = card.prompt.is_some();
        let sent = (card.state == EntryState::Sent).then(|| e.id.clone());
        let pipe = card.route.is_some();
        let signed = STANDARD.encode(self.identity.node.sign_entry_card(card)?);
        e.fingerprint = fingerprint(&signed, inline, pipe);
        e.card = Some(signed);
        if !e.question && !self.human_read(&e.id)? {
            self.human_put(Doc::Read { id: e.id.clone() })?;
        }
        self.human_put(Doc::Entry(e))?;
        // A fast recipient can acknowledge before the helper reports Sent.
        if let Some(id) = sent {
            self.reconcile_secret_receipt(&id)?;
        }
        self.sync_human()
    }

    fn checked_prompt(&self, id: &str) -> Result<(EntryCard, String)> {
        let entry = self
            .human_entry(id)?
            .filter(|e| !e.deleted)
            .context(UNAVAILABLE)?;
        let card = self.verify_card(&entry)?;
        ensure!(
            card.state == EntryState::Pending,
            "request is no longer pending"
        );
        self.check_destination(&card.ready, card.route.as_ref())?;
        Ok((card, entry.fingerprint))
    }

    fn prompt_connected(&self, card: &EntryCard) -> Result<bool> {
        let origin = &card.ready.collector.node_id;
        if origin == self.identity.node.id() {
            return Ok(true);
        }
        ensure!(self.inbox_link_allowed(origin), UNAVAILABLE);
        Ok(self.wire_version(origin)?
            >= if card.route.is_some() {
                crate::messages::wire::PRIVATE_PIPE_CAPABILITY
            } else {
                SECRET_ENTRY_CAPABILITY
            })
    }

    fn active_prompt(&self, id: &str) -> Result<(EntryCard, String)> {
        let (card, binding) = self.checked_prompt(id)?;
        ensure!(self.prompt_connected(&card)?, "requesting node unavailable");
        Ok((card, binding))
    }

    fn submitted(&self, id: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT 1 FROM secret_answers WHERE id=?1")?
            .exists([id])?)
    }

    // A second Desktop, a terminal claim or a delayed packet cannot replace
    // the first sealed response. Private keys stay in the destination helper.
    fn accept_response(&self, r: &Response) -> Result<()> {
        let (card, binding) = self.active_prompt(&r.id)?;
        ensure!(
            card.ready.collector.node_id == self.identity.node.id()
                && binding == r.binding
                && !card.route.as_ref().is_some_and(PrivateRoute::viewer),
            UNAVAILABLE
        );
        secret_handoff::file_part(&r.armor)?;
        self.db.execute(
            "INSERT OR IGNORE INTO secret_answers(id,expires,armor) VALUES(?1,?2,?3)",
            params![r.id, expires(&card.ready)?, r.armor],
        )?;
        Ok(())
    }

    pub(super) fn receive_secret_response(&self, peer: &str, value: Value) -> Result<()> {
        if value["scope"] != self.human_scope() || !self.inbox_link_allowed(peer) {
            return Ok(());
        }
        if let Ok(r) = serde_json::from_value::<Response>(value["secret_response"].clone()) {
            // Stale, invalid and already consumed answers must not stop the
            // ordered stream. Surface storage errors for transaction rollback.
            if let Err(e) = self.accept_response(&r)
                && e.is::<rusqlite::Error>()
            {
                return Err(e);
            }
        }
        Ok(())
    }

    pub(super) fn card_view(&self, e: &mut Entry) -> Result<Value> {
        let Ok(mut card) = self.verify_card(e) else {
            return Ok(json!({"state":"unavailable"}));
        };
        let expires = expires(&card.ready)?;
        if pending(card.state) && self.timestamp >= expires {
            card.state = EntryState::Expired;
            e.text = caption(&card);
        }
        let sent = card.state == EntryState::Pending && self.submitted(&e.id)?;
        let receipt = if card.state == EntryState::Sent {
            let (state, label) = match self.secret_receipt(e, &card.ready.collector.node_id)? {
                Some(true) => ("acknowledged", "Message acknowledged"),
                Some(false) => ("declined", "Delivery declined"),
                None if self.timestamp >= expires => {
                    ("unconfirmed", "Entry window closed · No receipt confirmed")
                }
                None => ("waiting", "Awaiting message receipt"),
            };
            e.text = format!(
                "Gent Secrets · {}\n•••••••• · {} · {label}",
                card.ready.purpose, card.ready.recipient.node_name
            );
            Some(state)
        } else {
            None
        };
        Ok(
            json!({"purpose":card.ready.purpose,"request_id":card.ready.request_id,
            "collector":card.ready.collector,"recipient":card.ready.recipient,"expires_at":expires,
            "state":card.state,"submitted":sent,"receipt":receipt,"route":card.route}),
        )
    }

    pub(in crate::store) fn secret_entry(&mut self, action: EntryAction) -> Result<Value> {
        let local = self.identity.node.id();
        ensure!(self.can_replicate(local), UNAVAILABLE);
        match action {
            EntryAction::View { id, public_key } => self.view_secret(&id, &public_key),
            EntryAction::Viewer { ready } => self.viewer(&ready, None),
            EntryAction::DeliverView {
                ready,
                public_key,
                armor,
            } => self.viewer(&ready, Some((public_key, armor))),
            EntryAction::Publish {
                ready,
                prompt,
                route,
            } => {
                ensure!(ready.collector.node_id == local, UNAVAILABLE);
                ensure!(prompt.as_ref().is_none_or(|p| p.valid()), UNAVAILABLE);
                self.check_destination(&ready, route.as_ref())?;
                let chat = &ready.collector.chat_id;
                let mid = entry_id(chat, &ready.request_id)?;
                if let Some(old) = self.human_entry(&mid)? {
                    let card = self.verify_card(&old)?;
                    ensure!(
                        card.state == EntryState::Pending
                            && card.ready == ready
                            && card.prompt == prompt
                            && card.route == route,
                        UNAVAILABLE
                    );
                    return Ok(json!({"id":mid}));
                }
                if ready.recipient != ready.collector {
                    use gent_protocol::secret_handoff::{Step, Transfer};
                    let confirmed = self.secret_transfer(Transfer {
                        request_id: ready.request_id.clone(),
                        collector: chat.clone(),
                        recipient: ready.recipient.chat_id.clone(),
                        purpose: ready.purpose.clone(),
                        local_generation: ready.collector.generation,
                        step: Step::Inspect,
                    })?;
                    ensure!(confirmed == json!(ready), UNAVAILABLE);
                }
                let catalog = self.tag_catalog()?;
                if !catalog.chats.contains_key(chat) {
                    self.conversation_tag(&catalog, &self.get_agent(chat)?)?;
                }
                let entry = Box::new(Entry {
                    id: mid.clone(),
                    thread: mid.clone(),
                    chat: chat.clone(),
                    name: ready.collector.chat_name.clone(),
                    at: requests::issued(&ready.request_id).context(UNAVAILABLE)?,
                    tags: self.enrollment(chat)?.tags,
                    user: false,
                    question: true,
                    fields: vec![],
                    reply_to: None,
                    fingerprint: String::new(),
                    submission: None,
                    attachments: vec![],
                    deleted: false,
                    text: String::new(),
                    card: None,
                });
                self.write_card(
                    entry,
                    EntryCard {
                        inbox: self.human_scope(),
                        route,
                        ready,
                        state: EntryState::Pending,
                        prompt,
                    },
                )?;
                Ok(json!({"id":mid}))
            }
            EntryAction::State {
                chat,
                request_id,
                state,
            } => {
                let mid = entry_id(&chat, &request_id)?;
                let entry = self
                    .human_entry(&mid)?
                    .filter(|e| !e.deleted)
                    .context(UNAVAILABLE)?;
                let mut card = self.verify_card(&entry)?;
                ensure!(
                    card.ready.collector.node_id == local && state != EntryState::Pending,
                    UNAVAILABLE
                );
                let direct = card.ready.recipient != card.ready.collector;
                ensure!(
                    (state != EntryState::Installed || !direct)
                        && (state != EntryState::Sent || direct),
                    UNAVAILABLE
                );
                if card.state == state {
                    return Ok(json!(true));
                }
                ensure!(pending(card.state), UNAVAILABLE);
                card.state = state;
                card.prompt = None;
                self.db.execute(
                    "DELETE FROM secret_answers WHERE id=?1 OR expires<=?2",
                    params![mid, self.timestamp],
                )?;
                self.write_card(entry, card)?;
                Ok(json!(true))
            }
            EntryAction::Collect { ready, pipe } => {
                ensure!(ready.collector.node_id == local, UNAVAILABLE);
                let mid = entry_id(&ready.collector.chat_id, &ready.request_id)?;
                let submitted = self.submitted(&mid)?;
                if !pipe && !submitted {
                    return Ok(Value::Null);
                }
                let (card, _) = self.active_prompt(&mid)?;
                ensure!(
                    ready == card.ready
                        && card.route.is_some() == pipe
                        && !card.route.as_ref().is_some_and(PrivateRoute::viewer),
                    UNAVAILABLE
                );
                if !submitted {
                    return Ok(Value::Null);
                }
                let armor: String = self.db.query_row(
                    "SELECT armor FROM secret_answers WHERE id=?1",
                    [mid],
                    |r| r.get(0),
                )?;
                Ok(json!(armor))
            }
            EntryAction::Review { id, pipe } => {
                let (card, binding) = self.checked_prompt(&id)?;
                ensure!(
                    card.route.is_some() == pipe
                        && !card.route.as_ref().is_some_and(PrivateRoute::viewer),
                    UNAVAILABLE
                );
                ensure!(!self.submitted(&id)?, "already submitted");
                if !self.prompt_connected(&card)? {
                    // The card can arrive through a replica or outlive the
                    // collector's last encrypted round trip. Request a fresh
                    // one on the existing link. An error would roll this back.
                    self.request_presence(&card.ready.collector.node_id)?;
                    return Ok(json!({"waiting_for":"connection"}));
                }
                Ok(
                    json!({"binding":binding,"ready":card.ready,"expires_at":expires(&card.ready)?,
                    "prompt":card.prompt,"route":card.route}),
                )
            }
            EntryAction::Submit { id, binding, armor } => {
                let (card, expected) = self.active_prompt(&id)?;
                ensure!(
                    binding == expected
                        && !self.submitted(&id)?
                        && !card.route.as_ref().is_some_and(PrivateRoute::viewer),
                    "request changed or already submitted"
                );
                let r = Response { id, binding, armor };
                let origin = &card.ready.collector.node_id;
                if origin == local {
                    self.accept_response(&r)?;
                } else {
                    secret_handoff::file_part(&r.armor)?;
                    let batch = json!({"scope":self.human_scope(),"secret_response":r});
                    self.queue(origin, Uuid::new_v4(), Event::HumanInbox { batch }, None)?;
                    self.db.execute(
                        "INSERT INTO secret_answers(id,expires) VALUES(?1,?2)",
                        params![r.id, expires(&card.ready)?],
                    )?;
                }
                self.human_put(Doc::Read { id: r.id })?;
                self.sync_human()?;
                Ok(json!({"submitted":true}))
            }
        }
    }
}
