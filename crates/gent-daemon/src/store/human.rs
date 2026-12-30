//! Human inbox. Owner access is separate from a chat's message mailbox.
//! Every write, including the Gent message that carries a human reply,
//! commits in the enclosing daemon transaction.
use super::*;
use gent_protocol::inbox::{Action, Activity, DEFAULT_PROMPT, Enrollment, Field, Tag};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
mod deletion;
mod delivery;
pub(super) use delivery::DeliveryScan;
mod forms;
mod handling;
mod markers;
mod owner_profile;
mod placement;
mod reactions;
mod receipts;
mod replication;
mod replies;
mod rooms;
mod secrets;
mod tags;
mod views;

const MAX_RECORD: usize = 128 * 1024;
const GENERAL: &str = "General";
const MAX_OPEN: usize = 64;
const MAX_STORAGE: i64 = 256 * 1024 * 1024;

#[derive(Debug)]
struct Full;
impl std::fmt::Display for Full {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Gent Inbox storage is full")
    }
}
impl std::error::Error for Full {}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    thread: String,
    chat: String,
    name: String,
    at: i64,
    user: bool,
    question: bool,
    text: String,
    tags: Vec<String>,
    fields: Vec<Field>,
    reply_to: Option<String>,
    fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    card: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submission: Option<String>,
    attachments: Vec<FileDescriptor>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    deleted: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Doc {
    Entry(Box<Entry>),
    Tag {
        name: String,
        settings: Tag,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifetime: Option<tags::Lifetime>,
    },
    Chat {
        chat: String,
        enrollment: Enrollment,
    },
    Retag {
        id: String,
        tags: Vec<String>,
    },
    CatchAll {
        enabled: bool,
    },
    Read {
        id: String,
    },
    Unread {
        id: String,
    },
    Closed {
        id: String,
        chat: String,
        reason: Reason,
    },
    Received {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receipt: Option<gent_crypto::secret_transfer::MessageReceipt>,
    },
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    Answered,
    AnsweredInChat,
    Withdrawn,
}

fn valid_tags(names: &[String]) -> Result<()> {
    ensure!(
        names.len() <= 16 && names.iter().collect::<BTreeSet<_>>().len() == names.len(),
        "expected at most 16 distinct inbox tags"
    );
    for s in names {
        ensure!(
            !s.is_empty() && s.len() <= 64 && s.trim() == s && !s.chars().any(char::is_control),
            "invalid inbox tag"
        );
    }
    Ok(())
}
fn id(s: &str) -> Result<()> {
    ensure!(
        Uuid::parse_str(s).is_ok_and(|u| !u.is_nil() && u.to_string() == s),
        "invalid inbox ID"
    );
    Ok(())
}
impl Doc {
    fn key(&self) -> Result<String> {
        Ok(match self {
            Self::Entry(e) => {
                id(&e.id)?;
                id(&e.chat)?;
                id(&e.thread)?;
                if let Some(parent) = &e.reply_to {
                    id(parent)?;
                    ensure!(e.id != *parent && e.thread != e.id, "invalid inbox reply");
                } else {
                    ensure!(e.thread == e.id, "invalid inbox thread root");
                }
                if let Some(submission) = &e.submission {
                    id(submission)?;
                    ensure!(e.user, "invalid submission");
                }
                config::label(&e.name)?;
                valid_tags(&e.tags)?;
                forms::validate(&e.fields)?;
                ensure!(
                    e.text.len() <= 32768
                        && !e.text.trim().is_empty()
                        && !e.text.contains('\0')
                        && (e.fields.is_empty() || e.question)
                        && e.at > 0
                        && e.attachments.len() <= 4,
                    "invalid inbox message"
                );
                format!("m/{}", e.id)
            }
            Self::Tag {
                name,
                settings,
                lifetime,
            } => {
                valid_tags(std::slice::from_ref(name))?;
                if lifetime.is_some() {
                    ensure!(name != GENERAL, "the built-in tag is permanent");
                }
                if let Some(color) = &settings.color {
                    tags::validate_color(color)?;
                }
                ensure!(
                    settings.description.len() <= 512,
                    "tag description exceeds 512 bytes"
                );
                format!("tag/{name}")
            }
            Self::Chat { chat, enrollment } => {
                id(chat)?;
                valid_tags(&enrollment.tags)?;
                if let Some(tag) = &enrollment.chat_tag {
                    tags::validate_color(&tag.color)?;
                    ensure!(
                        inbox::tag_token(&tag.name).as_ref() == Some(&tag.name),
                        "invalid chat tag"
                    );
                    ensure!(
                        !tag.disabled || enrollment.tags.is_empty(),
                        "disabled chat has shared tags"
                    );
                }
                ensure!(enrollment.prompt.len() <= 4096, "prompt exceeds 4096 bytes");
                format!("chat/{chat}")
            }
            Self::Retag { id: msg, tags } => {
                id(msg)?;
                valid_tags(tags)?;
                format!("retag/{msg}")
            }
            Self::CatchAll { .. } => "away".into(),
            Self::Read { id: msg } | Self::Unread { id: msg } => {
                id(msg)?;
                format!("read/{msg}")
            }
            Self::Received { id: msg, receipt } => {
                id(msg)?;
                if let Some(proof) = receipt {
                    id(&proof.collector)?;
                    receipts::key(&proof.collector, msg, proof.acknowledged)
                } else {
                    format!("received/{msg}")
                }
            }
            Self::Closed { id: msg, chat, .. } => {
                id(msg)?;
                id(chat)?;
                format!("closed/{msg}")
            }
        })
    }
}
pub(super) fn schema(db: &Connection) -> Result<()> {
    owner_profile::schema(db)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS human_items(
        seq INTEGER PRIMARY KEY AUTOINCREMENT, k TEXT UNIQUE NOT NULL, clock INTEGER NOT NULL,
        origin TEXT NOT NULL, doc TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS human_conversation ON human_items(json_extract(doc,'$.chat'),seq) WHERE k GLOB 'm/*';
        CREATE INDEX IF NOT EXISTS human_recent ON human_items(json_extract(doc,'$.at'),json_extract(doc,'$.chat')) WHERE k GLOB 'm/*';
        CREATE INDEX IF NOT EXISTS human_clock ON human_items(clock);
        CREATE TABLE IF NOT EXISTS human_held(id TEXT PRIMARY KEY,chat TEXT NOT NULL,entry TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS human_resolved(id TEXT PRIMARY KEY,chat TEXT NOT NULL,fingerprint TEXT NOT NULL,thread TEXT NOT NULL,retire_after INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS human_outbox(event TEXT PRIMARY KEY,away INTEGER);
        CREATE TRIGGER IF NOT EXISTS human_event_done AFTER DELETE ON network_events BEGIN DELETE FROM human_outbox WHERE event=OLD.id; END;
        CREATE INDEX IF NOT EXISTS human_submission ON human_items(json_extract(doc,'$.submission')) WHERE k GLOB 'm/*';
        CREATE INDEX IF NOT EXISTS human_outgoing ON human_items(json_extract(doc,'$.at'),seq)
            WHERE k GLOB 'm/*' AND json_extract(doc,'$.user')=1;
        CREATE TABLE IF NOT EXISTS human_peers(peer TEXT PRIMARY KEY,link BLOB NOT NULL,cursor INTEGER NOT NULL,availability INTEGER,seen INTEGER);
        CREATE TABLE IF NOT EXISTS human_advertised(
            peer TEXT PRIMARY KEY REFERENCES network_links(peer) ON DELETE CASCADE,
            link BLOB NOT NULL, availability INTEGER NOT NULL, styled INTEGER NOT NULL);
        CREATE TRIGGER IF NOT EXISTS human_forget AFTER DELETE ON network_links BEGIN DELETE FROM human_peers WHERE peer=OLD.peer; END;
        CREATE TABLE IF NOT EXISTS human_usage(singleton INTEGER PRIMARY KEY,bytes INTEGER NOT NULL);
        INSERT OR IGNORE INTO human_usage VALUES(1,0);
        CREATE TRIGGER IF NOT EXISTS human_usage_add AFTER INSERT ON human_items BEGIN UPDATE human_usage SET bytes=bytes+length(CAST(NEW.doc AS BLOB)); END;
        CREATE TRIGGER IF NOT EXISTS human_usage_drop AFTER DELETE ON human_items BEGIN UPDATE human_usage SET bytes=bytes-length(CAST(OLD.doc AS BLOB)); END;")?;
    markers::schema(db)?;
    handling::schema(db)?;
    // Keep signed card metadata out of every older projection. Even an
    // offline rollback can still display the public, masked history.
    if !db
        .prepare("SELECT 1 FROM pragma_table_info('human_items') WHERE name='card'")?
        .exists([])?
    {
        db.execute_batch("ALTER TABLE human_items ADD COLUMN card TEXT;")?;
    }
    db.execute_batch("CREATE TABLE IF NOT EXISTS secret_answers (
        id TEXT PRIMARY KEY, expires INTEGER NOT NULL, armor TEXT);
        CREATE TABLE IF NOT EXISTS secret_views(
            id TEXT PRIMARY KEY, binding TEXT NOT NULL, viewer TEXT NOT NULL,
            public_key TEXT NOT NULL, expires INTEGER NOT NULL, armor TEXT);
        CREATE INDEX IF NOT EXISTS view_expiry ON secret_views(expires);
        CREATE INDEX IF NOT EXISTS secret_expiry ON secret_answers(expires);
        CREATE TRIGGER IF NOT EXISTS human_card_add AFTER INSERT ON human_items WHEN NEW.card IS NOT NULL
            BEGIN UPDATE human_usage SET bytes=bytes+length(NEW.card); END;
        CREATE TRIGGER IF NOT EXISTS human_card_drop AFTER DELETE ON human_items WHEN OLD.card IS NOT NULL
            BEGIN UPDATE human_usage SET bytes=bytes-length(OLD.card); END;")?;
    // Keep the base document readable by a rolled-back V17 binary.
    if !db
        .prepare("SELECT 1 FROM pragma_table_info('human_items') WHERE name='style'")?
        .exists([])?
    {
        db.execute_batch("ALTER TABLE human_items ADD COLUMN style TEXT;")?;
    }
    // A rollback can still read the V17 base and V18 style. Retain deletion
    // metadata independently so it never enters an older peer's batch.
    if !db
        .prepare("SELECT 1 FROM pragma_table_info('human_items') WHERE name='lifetime'")?
        .exists([])?
    {
        db.execute_batch("ALTER TABLE human_items ADD COLUMN lifetime TEXT;")?;
    }
    if !db
        .prepare("SELECT 1 FROM pragma_table_info('human_items') WHERE name='deleted'")?
        .exists([])?
    {
        db.execute_batch("ALTER TABLE human_items ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0;")?;
    }
    // A rollback still sees an ordinary read marker. Only V26+ can
    // interpret a subsequent explicit reversal at the same document key.
    if !db
        .prepare("SELECT 1 FROM pragma_table_info('human_items') WHERE name='unread'")?
        .exists([])?
    {
        db.execute_batch("ALTER TABLE human_items ADD COLUMN unread INTEGER NOT NULL DEFAULT 0;")?;
    }
    // A rollback sees an ordinary marker under a private, card-derived ID.
    // It cannot mistake the marker for proof of a Gent Secrets receipt.
    if !db
        .prepare("SELECT 1 FROM pragma_table_info('human_items') WHERE name='receipt'")?
        .exists([])?
    {
        db.execute_batch("ALTER TABLE human_items ADD COLUMN receipt TEXT;")?;
    }
    db.execute_batch("CREATE INDEX IF NOT EXISTS human_reversed ON human_items(seq) WHERE unread=1;
        CREATE INDEX IF NOT EXISTS human_deletions ON human_items(seq) WHERE deleted=1;
        CREATE INDEX IF NOT EXISTS human_threads ON human_items(
            json_extract(doc,'$.thread'),seq,k,json_extract(doc,'$.user')
        ) WHERE k GLOB 'm/*' AND deleted=0;
        CREATE VIEW IF NOT EXISTS human_records AS
        SELECT seq,k,clock,origin,CASE WHEN style IS NULL THEN doc ELSE json_patch(doc,style) END AS doc
        FROM human_items;
        CREATE TRIGGER IF NOT EXISTS human_style_add AFTER INSERT ON human_items WHEN NEW.style IS NOT NULL
            BEGIN UPDATE human_usage SET bytes=bytes+length(NEW.style); END;
        CREATE TRIGGER IF NOT EXISTS human_style_drop AFTER DELETE ON human_items WHEN OLD.style IS NOT NULL
            BEGIN UPDATE human_usage SET bytes=bytes-length(OLD.style); END;")?;
    db.execute_batch("CREATE VIEW IF NOT EXISTS human_current AS
        SELECT seq,k,clock,origin,CASE WHEN lifetime IS NULL THEN doc ELSE json_patch(doc,lifetime) END AS doc
        FROM (SELECT seq,k,clock,origin,lifetime,CASE WHEN style IS NULL THEN doc ELSE json_patch(doc,style) END AS doc
              FROM human_items);
        CREATE VIEW IF NOT EXISTS human_latest AS
        SELECT c.seq,c.k,c.clock,c.origin,CASE WHEN m.deleted=1 THEN json_set(c.doc,'$.deleted',json('true')) ELSE c.doc END AS doc
        FROM human_current c JOIN human_items m ON c.seq=m.seq;
        CREATE VIEW IF NOT EXISTS human_cards AS
        SELECT c.seq,c.k,c.clock,c.origin,CASE WHEN m.card IS NULL THEN c.doc ELSE json_set(c.doc,'$.card',m.card) END AS doc
        FROM human_latest c JOIN human_items m ON c.seq=m.seq;
        CREATE VIEW IF NOT EXISTS human_flags AS
        SELECT c.seq,c.k,c.clock,c.origin,CASE WHEN m.unread=1 THEN json_set(c.doc,'$.type','unread') ELSE c.doc END AS doc
        FROM human_cards c JOIN human_items m ON c.seq=m.seq;
        CREATE VIEW IF NOT EXISTS human_receipts AS
        SELECT c.seq,c.k,c.clock,c.origin,CASE WHEN m.receipt IS NULL THEN c.doc ELSE json_set(c.doc,'$.receipt',json(m.receipt)) END AS doc
        FROM human_flags c JOIN human_items m ON c.seq=m.seq;
        CREATE INDEX IF NOT EXISTS human_proofs ON human_items(seq) WHERE receipt IS NOT NULL;
        CREATE INDEX IF NOT EXISTS human_local_cards ON human_items(origin,seq) WHERE card IS NOT NULL;
        CREATE TRIGGER IF NOT EXISTS human_receipt_add AFTER INSERT ON human_items WHEN NEW.receipt IS NOT NULL
            BEGIN UPDATE human_usage SET bytes=bytes+length(NEW.receipt); END;
        CREATE TRIGGER IF NOT EXISTS human_receipt_drop AFTER DELETE ON human_items WHEN OLD.receipt IS NOT NULL
            BEGIN UPDATE human_usage SET bytes=bytes-length(OLD.receipt); END;
        CREATE TRIGGER IF NOT EXISTS human_lifetime_add AFTER INSERT ON human_items WHEN NEW.lifetime IS NOT NULL
            BEGIN UPDATE human_usage SET bytes=bytes+length(NEW.lifetime); END;
        CREATE TRIGGER IF NOT EXISTS human_lifetime_drop AFTER DELETE ON human_items WHEN OLD.lifetime IS NOT NULL
            BEGIN UPDATE human_usage SET bytes=bytes-length(OLD.lifetime); END;")?;
    Ok(())
}

impl StoreSession<'_> {
    fn human_doc(&self, key: &str) -> Result<Option<Doc>> {
        let body: Option<String> = self
            .db
            .query_row("SELECT doc FROM human_receipts WHERE k=?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        body.map(|v| Ok(serde_json::from_str(&v)?)).transpose()
    }
    fn human_entry(&self, id: &str) -> Result<Option<Box<Entry>>> {
        Ok(match self.human_doc(&format!("m/{id}"))? {
            Some(Doc::Entry(e)) => Some(e),
            _ => None,
        })
    }
    fn human_held(&self, id: &str) -> Result<Option<Box<Entry>>> {
        let s: Option<String> = self
            .db
            .query_row("SELECT entry FROM human_held WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        s.map(|v| Ok(serde_json::from_str(&v)?)).transpose()
    }
    fn enrollment(&self, chat: &str) -> Result<Enrollment> {
        Ok(match self.human_doc(&format!("chat/{chat}"))? {
            Some(Doc::Chat { enrollment, .. }) => enrollment,
            _ => Enrollment::default(),
        })
    }
    fn catch_all(&self) -> Result<bool> {
        Ok(matches!(
            self.human_doc("away")?,
            Some(Doc::CatchAll { enabled: true })
        ))
    }

    fn human_read(&self, id: &str) -> Result<bool> {
        Ok(matches!(
            self.human_doc(&format!("read/{id}"))?,
            Some(Doc::Read { .. })
        ))
    }

    fn human_clock(&self) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT max(coalesce((SELECT max(clock) FROM human_items),0),
                        coalesce((SELECT max(clock) FROM human_handling),0),
                        coalesce((SELECT max(clock) FROM human_reactions),0))+1",
            [],
            |r| r.get(0),
        )?)
    }

    fn human_put(&self, doc: Doc) -> Result<()> {
        let clock = self.human_clock()?;
        // Reserve the lowest replicated tag clock for create-only chat writes.
        // Even the first owner write on an empty replica must take precedence.
        let clock = if matches!(doc, Doc::Tag { .. } | Doc::Chat { .. }) {
            clock.max(tags::CREATE_CLOCK + 1)
        } else {
            clock
        };
        self.merge_item(doc, clock, self.identity.node.id())?;
        Ok(())
    }
    fn merge_item(&self, mut doc: Doc, clock: i64, origin: &str) -> Result<bool> {
        // A tombstone retains routing and retry identity, never its old content.
        // Keep the base entry readable by older binaries on rollback.
        let deleted = if let Doc::Entry(e) = &mut doc
            && e.deleted
        {
            e.redact();
            e.deleted = false;
            true
        } else {
            false
        };
        let k = doc.key()?;
        let current: Option<(i64, String, i64, u8, bool)> = self
            .db
            .query_row(
                "SELECT clock,origin,length(CAST(doc AS BLOB))+coalesce(length(style),0)+coalesce(length(lifetime),0)+coalesce(length(card),0)+coalesce(length(receipt),0),
                 8*unread+4*(card IS NOT NULL)+2*(lifetime IS NOT NULL)+(style IS NOT NULL),deleted FROM human_items WHERE k=?1",
                [&k],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let answer_wins = matches!(
            doc,
            Doc::Closed {
                reason: Reason::Answered,
                ..
            }
        ) && matches!(
            self.human_doc(&k)?,
            Some(Doc::Closed {
                reason: Reason::AnsweredInChat | Reason::Withdrawn,
                ..
            })
        );
        // A relay may have delivered an older projection at this exact clock.
        let lifetime = match &mut doc {
            Doc::Tag { lifetime, .. } => lifetime.take().map(|v| json!({"lifetime":v}).to_string()),
            _ => None,
        };
        let (mut doc, style) = tags::split_style(doc);
        let card = match &mut doc {
            Doc::Entry(entry) => entry.card.take(),
            _ => None,
        };
        let unread = if let Doc::Unread { id } = doc {
            doc = Doc::Read { id };
            true
        } else {
            false
        };
        let receipt = match &mut doc {
            Doc::Received { receipt, .. } => receipt
                .take()
                .map(|proof| serde_json::to_string(&proof))
                .transpose()?,
            _ => None,
        };
        let detail = 8 * u8::from(unread)
            + 4 * u8::from(card.is_some())
            + 2 * u8::from(lifetime.is_some())
            + u8::from(style.is_some());
        // A delayed copy, even at a higher clock, cannot resurrect a message.
        if !answer_wins
            && current.as_ref().is_some_and(|(c, o, _, styled, removed)| {
                (*removed, *c, o.as_str(), *styled) >= (deleted, clock, origin, detail)
            })
        {
            return Ok(false);
        }
        // Never let a concurrent in-chat cleanup obscure an accepted answer.
        if let Doc::Closed { id, reason, .. } = &doc
            && !matches!(reason, Reason::Answered)
            && matches!(
                self.human_doc(&format!("closed/{id}"))?,
                Some(Doc::Closed {
                    reason: Reason::Answered,
                    ..
                })
            )
        {
            return Ok(false);
        }
        let body = serde_json::to_string(&doc)?;
        let card_bytes =
            card.as_ref().map_or(0, String::len) + receipt.as_ref().map_or(0, String::len);
        ensure!(
            body.len() + card_bytes <= MAX_RECORD,
            "inbox record too large"
        );
        let used: i64 = self
            .db
            .query_row("SELECT bytes FROM human_usage", [], |r| r.get(0))?;
        // Leave space for receipts and answers to questions already admitted.
        let limit = if matches!(&doc, Doc::Entry(e) if !e.user && !deleted)
            || (clock == tags::CREATE_CLOCK && matches!(doc, Doc::Tag { .. }))
        {
            MAX_STORAGE - 8 * 1024 * 1024
        } else {
            MAX_STORAGE
        };
        if used - current.as_ref().map_or(0, |r| r.2)
            + (body.len()
                + card_bytes
                + style.as_ref().map_or(0, String::len)
                + lifetime.as_ref().map_or(0, String::len)) as i64
            > limit
        {
            return Err(Full.into());
        }
        if let Doc::CatchAll { enabled } = &doc {
            // An offline peer must not momentarily enable a superseded switch.
            // Replay current records for any batch retired with the old switch.
            self.db.execute("UPDATE human_peers SET cursor=0 WHERE peer IN (SELECT n.peer FROM network_events n JOIN human_outbox o ON o.event=n.id WHERE o.away<>?1)",[enabled])?;
            self.db.execute("UPDATE network_events SET cancelled=1 WHERE id IN (SELECT event FROM human_outbox WHERE away<>?1)",[enabled])?;
        }
        if deleted {
            self.db
                .execute("DELETE FROM secret_views WHERE id=?1", [&k[2..]])?;
        }
        if deleted || matches!(&doc,Doc::Entry(e) if e.private_entry() && !e.question) {
            self.db
                .execute("DELETE FROM secret_answers WHERE id=?1", [&k[2..]])?;
        }
        if current.is_some() {
            self.db
                .execute("DELETE FROM human_items WHERE k=?1", [&k])?;
        }
        self.db.execute(
            "INSERT INTO human_items(k,clock,origin,doc,style,lifetime,deleted,card,unread,receipt) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![k, clock, origin, body, style, lifetime, deleted, card, unread, receipt],
        )?;
        Ok(true)
    }

    // Storage pressure in an optional replica must not stop the ordered
    // transport carrying unrelated traffic. Expose incomplete sync to owners.
    fn replica_result<T>(&self, result: Result<T>) -> Result<Option<T>> {
        match result {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.is::<Full>() => {
                self.db.execute(
                    "INSERT OR IGNORE INTO metadata VALUES('human_overflow','1')",
                    [],
                )?;
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
    fn publish_held(&self) -> Result<()> {
        if !self.catch_all()? {
            return Ok(());
        }
        let mut stmt = self.db.prepare("SELECT entry FROM human_held")?;
        let entries = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for body in entries {
            let e: Box<Entry> = serde_json::from_str(&body)?;
            let id = e.id.clone();
            if self
                .get_agent(&e.chat)
                .is_ok_and(|a| !a.revoked && self.local_node(&a.node_id))
                && self.human_doc(&format!("closed/{}", e.id))?.is_none()
                && self
                    .replica_result(self.human_put(Doc::Entry(e)))?
                    .is_none()
            {
                break;
            }
            self.db
                .execute("DELETE FROM human_held WHERE id=?1", [id])?;
        }
        Ok(())
    }

    pub(super) fn human_agent(&mut self, who: &Agent, op: AgentOp) -> Result<Value> {
        self.authorize_registration_admin(self.identity.node.id())?;
        let fingerprint = hash(&serde_json::to_string(&op)?);
        match op {
            AgentOp::UserContext => Ok(connector_hint(who, self.user_context(&who.id)?)),
            AgentOp::UserTagCreate {
                name,
                description,
                color,
            } => self.create_shared_tag(&who.id, &name, description, color),
            AgentOp::UserResolve {
                message_id,
                withdraw,
            } => {
                if self
                    .db
                    .prepare_cached("SELECT 1 FROM human_resolved WHERE id=?1 AND chat=?2")?
                    .exists(params![message_id, who.id])?
                {
                    return Ok(json!({"duplicate":true,"resolved":true}));
                }
                let item = self
                    .human_entry(&message_id)?
                    .or(self.human_held(&message_id)?)
                    .context(UNAVAILABLE)?;
                ensure!(item.chat == who.id, UNAVAILABLE);
                if item.deleted {
                    return Ok(json!({"duplicate":true,"resolved":true}));
                }
                ensure!(item.question && !item.private_entry(), UNAVAILABLE);
                if let Some(status) = self.human_doc(&format!("closed/{message_id}"))? {
                    return Ok(json!({"duplicate":true,"status":status}));
                }
                if self
                    .db
                    .execute("DELETE FROM human_held WHERE id=?1", [&message_id])?
                    == 0
                {
                    self.human_put(Doc::Closed {
                        id: message_id,
                        chat: who.id.clone(),
                        reason: if withdraw {
                            Reason::Withdrawn
                        } else {
                            Reason::AnsweredInChat
                        },
                    })?;
                    self.sync_human()?;
                } else {
                    self.db.execute(
                        "DELETE FROM human_resolved WHERE retire_after<=?1",
                        [self.timestamp],
                    )?;
                    self.db.execute(
                        "INSERT INTO human_resolved VALUES(?1,?2,?3,?4,?5)",
                        params![
                            message_id,
                            who.id,
                            item.fingerprint,
                            item.thread,
                            self.timestamp + requests::LIFETIME + requests::CLOCK_SKEW
                        ],
                    )?;
                }
                Ok(json!({"resolved":true}))
            }
            AgentOp::UserPost {
                request_id,
                text,
                question,
                fields,
                mut tags,
                reply_to,
            } => {
                // A post is not an ordinary send. Keep the two ID spaces
                // disjoint even if the agent accidentally reuses a request ID.
                let mid = gent_crypto::scoped_id(
                    b"gent/inbox-post/v1\0",
                    &[
                        Uuid::parse_str(&who.id)?.as_bytes(),
                        Uuid::parse_str(&request_id)?.as_bytes(),
                    ],
                )
                .to_string();
                if let Some(old) = self.human_entry(&mid)?.or(self.human_held(&mid)?) {
                    ensure!(
                        old.fingerprint == fingerprint,
                        "request ID already used for a different post"
                    );
                    return Ok(
                        json!({"message_id":mid,"thread":old.thread,"duplicate":true,"held":self.human_held(&mid)?.is_some()}),
                    );
                }
                if let Some((old, thread)) = self
                    .db
                    .query_row(
                        "SELECT fingerprint,thread FROM human_resolved WHERE id=?1 AND chat=?2",
                        params![mid, who.id],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                    )
                    .optional()?
                {
                    ensure!(
                        old == fingerprint,
                        "request ID already used for a different post"
                    );
                    return Ok(
                        json!({"message_id":mid,"thread":thread,"duplicate":true,"resolved":true}),
                    );
                }
                requests::admit(&request_id, self.timestamp)?;
                let enroll = self.enrollment(&who.id)?;
                let parent = if let Some(target) = &reply_to {
                    let e = self.human_entry(target)?.context(UNAVAILABLE)?;
                    ensure!(e.chat == who.id && (!e.deleted || e.user), UNAVAILABLE);
                    Some(e)
                } else {
                    None
                };
                let catalog = self.tag_catalog()?;
                tags = catalog.resolve(&tags)?;
                let enrolled = enroll.active();
                for name in enroll.tags {
                    if catalog.shared.contains_key(&name) && !tags.contains(&name) {
                        tags.push(name);
                    }
                }
                let thread = parent
                    .as_ref()
                    .map_or_else(|| mid.clone(), |e| e.thread.clone());
                let held =
                    !enrolled && !self.catch_all()? && !parent.as_ref().is_some_and(|p| p.user);
                ensure!(
                    enrolled || question || parent.as_ref().is_some_and(|p| p.user),
                    "chat is not enrolled in Gent Inbox"
                );
                if question {
                    ensure!(
                        self.pending_questions(&who.id)?.len() < MAX_OPEN,
                        "too many open inbox questions for this chat"
                    );
                }
                let doc = Doc::Entry(Box::new(Entry {
                    card: None,
                    deleted: false,
                    id: mid.clone(),
                    thread: thread.clone(),
                    chat: who.id.clone(),
                    name: who.name.clone(),
                    at: self.timestamp,
                    user: false,
                    question,
                    text,
                    tags,
                    fields,
                    reply_to,
                    fingerprint,
                    submission: None,
                    attachments: vec![],
                }));
                doc.key()?;
                if held {
                    let Doc::Entry(e) = doc else { unreachable!() };
                    let body = serde_json::to_string(&e)?;
                    ensure!(
                        body.len() <= MAX_RECORD
                            && self
                                .db
                                .query_row("SELECT COUNT(*) FROM human_held", [], |r| r
                                    .get::<_, u64>(0))?
                                < 512,
                        "held questions quota exceeded"
                    );
                    self.db.execute(
                        "INSERT INTO human_held VALUES(?1,?2,?3)",
                        params![mid, who.id, body],
                    )?;
                } else {
                    self.human_put(doc)?;
                    self.sync_human()?;
                }
                Ok(json!({"message_id":mid,"thread":thread,"held":held,"duplicate":false}))
            }
            _ => unreachable!(),
        }
    }
    fn human_revision(&self) -> Result<i64> {
        Ok(self
            .db
            .prepare_cached("SELECT coalesce(max(seq),0) FROM human_items")?
            .query_row([], |r| r.get(0))?)
    }

    // Fence a single marker change inside this transaction. A presenter can
    // advance its matching cursor only if it has all preceding changes.
    fn marker_receipt(&self, mut result: Value, before: i64, after: i64) -> Value {
        result["change"] = json!({"inbox":self.human_scope(),"before":before,"after":after});
        result
    }

    pub(super) fn human_owner(&mut self, action: Action) -> Result<Value> {
        self.authorize_registration_admin(self.identity.node.id())?;
        let change = match action {
            Action::Profile => return self.owner_profile(),
            Action::SetProfile {
                inbox,
                expected,
                profile,
            } => {
                return self.save_owner_profile(inbox, expected, profile);
            }
            Action::Revision => {
                let revision = self.human_revision()?;
                let deleted_through: i64 = self.db.query_row(
                    "SELECT coalesce(max(seq),0) FROM human_items WHERE deleted=1",
                    [],
                    |r| r.get(0),
                )?;
                let profiles: Option<String> = self
                    .db
                    .query_row(
                        "SELECT value FROM metadata WHERE key='profile_revision'",
                        [],
                        |r| r.get(0),
                    )
                    .optional()?;
                return Ok(
                    json!({"revision":revision,"handling_revision":self.mark_revision(markers::HANDLING)?,"reaction_revision":self.mark_revision(markers::REACTIONS)?,"inbox":self.human_scope(),"profile_revision":profiles,"owner_version":self.profile_version()?,"deleted_through":deleted_through}),
                );
            }
            Action::Deletions { after } => return self.deletions(after),
            Action::DeleteMessages { inbox, message_ids } => {
                ensure!(
                    self.human_scope() == inbox,
                    "Inbox changed, review the messages again"
                );
                return self.delete_messages(&message_ids);
            }
            Action::Retag { message_id, tags } => {
                ensure!(
                    self.human_entry(&message_id)?.is_some_and(|e| !e.deleted),
                    UNAVAILABLE
                );
                let tags = self.tag_catalog()?.resolve(&tags)?;
                Doc::Retag {
                    id: message_id,
                    tags,
                }
            }
            Action::Settings => return self.human_settings(),
            Action::RefreshHosts => return self.refresh_human_hosts(),
            Action::Chat {
                chat,
                mut enrollment,
            } => {
                let target = self.get_agent(&chat)?;
                ensure!(
                    !target.revoked && self.state.may_exchange_data(&target.node_id),
                    UNAVAILABLE
                );
                let catalog = self.tag_catalog()?;
                enrollment.tags = catalog.resolve(&enrollment.tags)?;
                catalog.prepare_chat(&chat, &target.name, &mut enrollment)?;
                Doc::Chat { chat, enrollment }
            }
            Action::Tag { name, settings } => self.tag_catalog()?.save_tag(&name, settings)?,
            Action::DeleteTag {
                name,
                chat,
                expected,
            } => self.delete_tag(&name, chat, &expected)?,
            Action::CatchAll { enabled } => Doc::CatchAll { enabled },
            Action::React {
                inbox,
                message_id,
                reaction,
            } => {
                ensure!(
                    self.human_scope() == inbox,
                    "Inbox changed, review the message again"
                );
                return self.react(message_id, reaction);
            }
            Action::Handle {
                message_id,
                handled,
            } => return self.mark_handled(message_id, handled),
            Action::ReadMessages { inbox, message_ids } => {
                ensure!(
                    self.human_scope() == inbox,
                    "Inbox changed, review the messages again"
                );
                ensure!(
                    (1..=64).contains(&message_ids.len()),
                    "select up to 64 messages"
                );
                let before = self.human_revision()?;
                let mut saved = 0;
                for mid in message_ids {
                    id(&mid)?;
                    // A peer can remove a post during the dwell. Don't lose
                    // the rest of the receipts or recreate a deleted entry.
                    if self
                        .human_entry(&mid)?
                        .is_some_and(|e| !e.deleted && !e.user)
                        && !self.human_read(&mid)?
                    {
                        self.human_put(Doc::Read { id: mid })?;
                        saved += 1;
                    }
                }
                // Publishing held questions can add new mail. Never include
                // those sequences in a receipt for read markers.
                let receipt =
                    self.marker_receipt(json!({"saved":saved}), before, self.human_revision()?);
                if saved > 0 {
                    self.publish_held()?;
                    self.sync_human()?;
                }
                return Ok(receipt);
            }
            Action::Read { message_id } => {
                ensure!(
                    self.human_entry(&message_id)?.is_some_and(|e| !e.deleted),
                    UNAVAILABLE
                );
                if self.human_read(&message_id)? {
                    return Ok(json!({"read":true}));
                }
                Doc::Read { id: message_id }
            }
            Action::Unread { message_id } => {
                ensure!(
                    self.human_entry(&message_id)?
                        .is_some_and(|e| !e.deleted && !e.user),
                    UNAVAILABLE
                );
                if !self.human_read(&message_id)? {
                    return Ok(json!({"read":false}));
                }
                Doc::Unread { id: message_id }
            }
            Action::List {
                after,
                thread,
                tag,
                pending,
            } => {
                return self.human_list(
                    Activity {
                        after,
                        pending,
                        tag,
                        ..Default::default()
                    },
                    thread,
                    false,
                );
            }
            Action::Activity(query) => return self.human_list(query, None, true),
            Action::Overview => return self.human_overview(),
            Action::Paths => {
                let a = self.inbox_sender()?;
                return self.file_paths(&a);
            }
            Action::Import {
                request_id,
                name,
                media_type,
            } => {
                let a = self.inbox_sender()?;
                return self.file_import(&a, &request_id, &name, &media_type);
            }
            action @ (Action::Send { .. } | Action::Direct { .. }) => {
                return self.human_send(action);
            }
            action @ Action::Reply { .. } => return self.human_reply(action),
        };
        let tag = matches!(change, Doc::Chat { .. } | Doc::Tag { .. });
        let read = matches!(change, Doc::Read { .. } | Doc::Unread { .. });
        let before = read.then(|| self.human_revision()).transpose()?;
        self.human_put(change)?;
        let mut result = json!({"saved":true});
        if let Some(before) = before {
            result = self.marker_receipt(result, before, self.human_revision()?);
        }
        if tag {
            result["tag_version"] = json!(self.tag_version(self.db.last_insert_rowid()));
        }
        self.publish_held()?;
        self.sync_human()?;
        Ok(result)
    }
}
