//! Bind application delivery to the signed messaging interval of both chats.
//! A missing row denotes interval zero, including messages in older databases.
use super::*;
use crate::messages::{Event, directory::Envelope, directory::Reply};

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS message_admissions (
            message TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL CHECK(revision>0));",
    )?;
    Ok(())
}

impl StoreSession<'_> {
    pub(super) fn chat_floor(&self, a: &str, b: &str) -> Option<u64> {
        Some(
            self.state
                .data_revision_floor(a)?
                .max(self.state.data_revision_floor(b)?),
        )
    }

    pub(super) fn admitted_message(&self, id: &str, a: &str, b: &str) -> Result<bool> {
        match self.chat_floor(a, b) {
            None => Ok(false),
            Some(0) => Ok(true),
            Some(floor) => Ok(self
                .db
                .prepare_cached(
                    "SELECT 1 FROM message_admissions WHERE message=?1 AND revision>=?2",
                )?
                .exists(params![id, floor])?),
        }
    }

    pub(super) fn remember_admission(&self, message: &str, a: &str, b: &str) -> Result<()> {
        let floor = self.chat_floor(a, b).context(UNAVAILABLE)?;
        if floor > 0 {
            self.db.execute(
                "INSERT INTO message_admissions VALUES(?1,?2)",
                params![message, floor],
            )?;
        }
        Ok(())
    }

    pub(super) fn queued_record_allowed(&self, peer: &str, body: &[u8]) -> Result<bool> {
        // The common cluster with no suspension history need not decode the
        // whole wire record again for every outbound fragment.
        if self.state.state().suspension_generation == 0 {
            return Ok(true);
        }
        let record: crate::messages::Record = serde_json::from_slice(body)?;
        self.record_allowed(peer, &record.event, record.authority.revision)
    }

    /// Called on the authenticated physical link and again for the logical
    /// endpoints carried within it. Dropped records must still consume their
    /// sequence and final fragment, including any piggybacked directory view.
    pub(super) fn record_allowed(&self, peer: &str, event: &Event, revision: u64) -> Result<bool> {
        let allowed = |node: &str| {
            self.state
                .data_revision_floor(node)
                .is_some_and(|r| r <= revision)
        };
        if !allowed(self.identity.node.id()) || !allowed(peer) {
            return Ok(false);
        }
        Ok(self
            .record_nodes(event)?
            .is_some_and(|nodes| nodes.iter().all(|node| allowed(node))))
    }

    // Physical stream endpoints are independently authenticated. These are the
    // additional logical identities inside the record, including forwarded jobs.
    fn record_nodes(&self, event: &Event) -> Result<Option<Vec<String>>> {
        let agent_node = |id: &str| {
            self.db
                .query_row("SELECT node_id FROM agents WHERE id=?1", [id], |r| {
                    r.get::<_, String>(0)
                })
                .optional()
        };
        Ok(Some(match event {
            Event::Message {
                sender, message, ..
            } => {
                let Some(node) = agent_node(&message.recipient)? else {
                    return Ok(None);
                };
                vec![sender.node.clone(), node]
            }
            Event::Receipt { message_id, .. } => self
                .db
                .query_row(
                    "SELECT a.node_id,b.node_id FROM messages m
                 JOIN agents a ON a.id=m.sender JOIN agents b ON b.id=m.recipient WHERE m.id=?1",
                    [message_id],
                    |r| Ok(vec![r.get(0)?, r.get(1)?]),
                )
                .optional()?
                .unwrap_or_default(),
            Event::Registration { agent }
            | Event::ConversationActivity { agent, .. }
            | Event::Dashboard { agent, .. } => vec![agent.node.clone()],
            Event::Directory { envelope } => match envelope.as_ref() {
                Envelope::Push { chats }
                | Envelope::Reply {
                    result: Reply::Leaves { chats },
                    ..
                } => chats
                    .iter()
                    .filter(|c| self.state.state().nodes.contains_key(&c.node))
                    .map(|c| c.node.clone())
                    .collect(),
                _ => vec![],
            },
            Event::Mesh { envelope } => vec![envelope.origin.clone(), envelope.target.clone()],
            Event::OwnerPreparation { envelope } => vec![
                envelope.origin.clone(),
                envelope.target.clone(),
                envelope.plan.source.clone(),
                envelope.plan.successor.clone(),
            ],
            Event::UnregisterChat { agent, .. } => {
                let Some(node) = agent_node(&agent.to_string())? else {
                    return Ok(None);
                };
                vec![node]
            }
            Event::ConfigurationResult {
                decided_by: Some(writer),
                ..
            } => vec![writer.clone()],
            Event::ConfigurationRequest { edit, .. } => match administration::edit_identity(edit) {
                Some((admin, _)) => {
                    let Some(node) = agent_node(admin)? else {
                        return Ok(None);
                    };
                    vec![node]
                }
                None => vec![],
            },
            Event::HumanInbox { .. }
            | Event::Direct { .. }
            | Event::NodeInvite { .. }
            | Event::Presence { .. }
            | Event::ConfigurationResult {
                decided_by: None, ..
            } => vec![],
        }))
    }
}

impl Store {
    // Sealed records share a sequence space across logical chats. The receiving
    // carrier consumes stale records without applying them and advances to the
    // next chat. Only a suspended physical participant stops this transport.
    pub(crate) fn check_data_outgoing(&self, group: &[u8]) -> Result<()> {
        self.data_peer(&self.db, group, true)?;
        Ok(())
    }
}
