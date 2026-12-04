//! Direct file grants are scoped to the two native chats that exchanged the offer.
//! Only metadata and the fsynced receiver cursor are stored in SQLite.
use super::*;
use files::transfer::{self, SourceStamp};
pub(crate) use files::transfer::{ReceiverFile, ReverifyReceiver, VerifiedReceiver};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod checkins;
mod control;
mod ranges;
mod retention;
pub(crate) use ranges::{DirectFileJob, DirectFileUnavailable};

const IDLE_SECONDS: i64 = 7 * 24 * 60 * 60;
const MAX_ROWS: usize = 4096;

pub(crate) fn retryable_file_io(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(|cause| {
            matches!(
                cause.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
            )
        })
}

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS direct_file_transfers (
        message_id TEXT PRIMARY KEY, direction TEXT NOT NULL CHECK(direction IN ('send','receive')),
        state TEXT NOT NULL CHECK(state IN ('offered','accepted','complete','cancelled','failed','expired')),
        peer TEXT NOT NULL, binding TEXT NOT NULL, size_bytes TEXT NOT NULL,
        served_bytes TEXT NOT NULL DEFAULT '0', eof_checked INTEGER NOT NULL DEFAULT 0,
        transferred_bytes TEXT NOT NULL DEFAULT '0', deadline INTEGER NOT NULL,
        source TEXT, reservation TEXT, receiver TEXT, path TEXT, error TEXT,
        pending_ack INTEGER NOT NULL DEFAULT 0, cleanup INTEGER NOT NULL DEFAULT 0,
        cleanup_after INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX IF NOT EXISTS direct_file_peer ON direct_file_transfers(peer,state,deadline);
        CREATE INDEX IF NOT EXISTS direct_file_deadline ON direct_file_transfers(deadline);")?;
    checkins::schema(db)
}

pub(in crate::store) fn source_in_use(
    db: &Connection,
    agent: &str,
    name: &str,
    timestamp: i64,
) -> Result<bool> {
    Ok(db.prepare_cached("SELECT 1 FROM direct_file_transfers WHERE direction='send' AND state IN ('offered','accepted')
        AND deadline>?3 AND json_extract(binding,'$.sender.chat')=?1 AND json_extract(binding,'$.descriptor.name')=?2 LIMIT 1")?
        .exists(params![agent,name,timestamp])?)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Principal {
    chat: String,
    node: String,
    key: [u8; 32],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Binding {
    sender: Principal,
    recipient: Principal,
    descriptor: DirectFileOffer,
    // This floor is permanent, even when the ordinary message has expired.
    revision: u64,
    offer_expires: i64,
}

struct Row {
    binding: Binding,
    direction: String,
    state: String,
    peer: String,
    offset: u64,
    served: u64,
    eof_checked: bool,
    deadline: i64,
    source: Option<String>,
    reservation: Option<String>,
    receiver: Option<String>,
    path: Option<String>,
    error: Option<String>,
}

impl Row {
    fn load(db: &Connection, id: &str) -> Result<Option<Self>> {
        let mut stmt = db.prepare_cached("SELECT binding,direction,state,peer,transferred_bytes,deadline,source,reservation,
            receiver,path,error,served_bytes,eof_checked FROM direct_file_transfers WHERE message_id=?1")?;
        let mut rows = stmt.query([id])?;
        let Some(r) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(Self {
            binding: serde_json::from_str(&r.get::<_, String>(0)?)?,
            direction: r.get(1)?,
            state: r.get(2)?,
            peer: r.get(3)?,
            offset: r.get::<_, String>(4)?.parse()?,
            deadline: r.get(5)?,
            source: r.get(6)?,
            reservation: r.get(7)?,
            receiver: r.get(8)?,
            path: r.get(9)?,
            error: r.get(10)?,
            served: r.get::<_, String>(11)?.parse()?,
            eof_checked: r.get(12)?,
        }))
    }

    fn local(&self) -> &Principal {
        if self.direction == "send" {
            &self.binding.sender
        } else {
            &self.binding.recipient
        }
    }

    fn status(&self, id: &str, now: i64) -> Value {
        let expired = matches!(self.state.as_str(), "offered" | "accepted") && self.deadline <= now;
        let d = &self.binding.descriptor;
        let mut value = json!({"message_id":id,"direction":self.direction,
            "state":if expired {"expired"} else {&self.state},
            "name":d.name,"media_type":d.media_type,"size_bytes":d.bytes,"transferred_bytes":self.offset,
            "expires_at":self.deadline});
        if let Some(path) = &self.path {
            value["path"] = json!(path);
        }
        if let Some(error) = &self.error {
            value["error"] = json!(error);
        }
        value
    }
}

fn validate_descriptor(d: &DirectFileOffer) -> Result<()> {
    ensure!(d.version == 1, "unsupported direct file offer");
    ensure!(
        !d.name.contains(['/', '\\']) && d.name != "." && d.name != "..",
        "invalid file basename"
    );
    config::label(&d.name)?;
    config::label(&d.media_type)?;
    Ok(())
}

fn descriptor(message: &Message) -> Result<DirectFileOffer> {
    let [part] = message.files.as_slice() else {
        anyhow::bail!("message is not a direct file offer")
    };
    ensure!(
        part.media_type == DIRECT_FILE_OFFER_MEDIA_TYPE
            && part.data_base64.len() <= 4096
            && message.relay.is_none()
            && message.reply_to.is_none()
            && message.attachments.is_empty()
            && message.exchange_id == message.id,
        "message is not a direct file offer"
    );
    let d: DirectFileOffer = serde_json::from_slice(&STANDARD.decode(&part.data_base64)?)?;
    validate_descriptor(&d)?;
    ensure!(part.name == d.name, "direct file offer name mismatch");
    Ok(d)
}

impl StoreSession<'_> {
    fn file_principal(&self, agent: &Agent) -> Option<Principal> {
        let member = self.state.state().nodes.get(&agent.node_id)?;
        (!agent.revoked && member.hosted_by.is_none()).then(|| Principal {
            chat: agent.id.clone(),
            node: agent.node_id.clone(),
            key: member.signing_key,
        })
    }

    fn native_file_principal(&self, chat: &str) -> Result<(Principal, Agent)> {
        let agent = self.get_agent(chat)?;
        let principal = self
            .file_principal(&agent)
            .context("direct files require active native chats")?;
        Ok((principal, agent))
    }

    fn direct_file_binding(&self, message: &Message) -> Result<Binding> {
        ensure!(
            self.deliverable(message)?,
            "direct file offer expired or permission withdrawn"
        );
        let (sender, _) = self.native_file_principal(&message.sender)?;
        let (recipient, _) = self.native_file_principal(&message.recipient)?;
        ensure!(
            sender.node != recipient.node,
            "direct files require a separate native peer"
        );
        let revision = self
            .chat_floor(&sender.node, &recipient.node)
            .context(UNAVAILABLE)?;
        Ok(Binding {
            sender,
            recipient,
            revision,
            descriptor: descriptor(message)?,
            offer_expires: message.expires_at,
        })
    }

    fn file_grant_allowed(&self, b: &Binding) -> Result<bool> {
        self.state.require_fresh(self.timestamp.try_into()?)?;
        let a = self.get_agent(&b.sender.chat)?;
        let z = self.get_agent(&b.recipient.chat)?;
        Ok(self.file_principal(&a).as_ref() == Some(&b.sender)
            && self.file_principal(&z).as_ref() == Some(&b.recipient)
            && self
                .chat_floor(&a.node_id, &z.node_id)
                .is_some_and(|floor| floor <= b.revision)
            && self.config.policy.can_open(&a, &z))
    }

    fn check_file_grant(&self, b: &Binding) -> Result<()> {
        ensure!(
            self.file_grant_allowed(b)?,
            "direct file permission withdrawn"
        );
        Ok(())
    }

    fn file_capacity(&self) -> Result<()> {
        ensure!(
            self.db
                .query_row("SELECT COUNT(*) FROM direct_file_transfers", [], |r| r
                    .get::<_, usize>(0))?
                < MAX_ROWS,
            "direct file transfer history is full"
        );
        Ok(())
    }
}
