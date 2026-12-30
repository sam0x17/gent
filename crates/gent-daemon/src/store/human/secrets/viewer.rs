//! The signed card contains no secret or ciphertext. The first foreground
//! Desktop to claim it supplies a fresh recipient. Only that peer gets the
//! corresponding age envelope, addressed directly over the admin link.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    id: String,
    binding: String,
    public_key: String,
    armor: Option<String>,
}

fn check_key(key: &str) -> Result<()> {
    ensure!(
        key.len() <= 128 && key.parse::<age::x25519::Recipient>().is_ok(),
        UNAVAILABLE
    );
    Ok(())
}

impl StoreSession<'_> {
    fn send_view(&self, to: &str, p: &Packet) -> Result<()> {
        ensure!(self.inbox_link_allowed(to), UNAVAILABLE);
        let batch = json!({"scope":self.human_scope(),"secret_view":p});
        self.queue(to, Uuid::new_v4(), Event::HumanInbox { batch }, None)
    }

    fn accept_view(&self, peer: &str, p: Packet) -> Result<()> {
        check_key(&p.public_key)?;
        let entry = self
            .human_entry(&p.id)?
            .filter(|e| !e.deleted)
            .context(UNAVAILABLE)?;
        let card = self.verify_card(&entry)?;
        let deadline = expires(&card.ready)?;
        ensure!(
            deadline > self.timestamp && card.route.as_ref().is_some_and(PrivateRoute::viewer),
            UNAVAILABLE
        );
        self.check_destination(&card.ready, card.route.as_ref())?;
        let local = self.identity.node.id();
        if let Some(armor) = p.armor {
            ensure!(
                card.ready.collector.node_id == peer
                    && matches!(card.state, EntryState::Pending | EntryState::Installed)
                    && secret_handoff::valid_armor(armor.as_bytes()),
                UNAVAILABLE
            );
            self.db.execute("UPDATE secret_views SET armor=?5 WHERE id=?1 AND binding=?2 AND viewer=?3 AND public_key=?4 AND armor IS NULL",
                params![p.id,p.binding,local,p.public_key,armor])?;
        } else {
            ensure!(
                card.ready.collector.node_id == local
                    && card.state == EntryState::Pending
                    && entry.fingerprint == p.binding,
                UNAVAILABLE
            );
            self.db.execute("INSERT OR IGNORE INTO secret_views(id,binding,viewer,public_key,expires) VALUES(?1,?2,?3,?4,?5)",
                params![p.id,p.binding,peer,p.public_key,deadline])?;
        }
        Ok(())
    }

    pub(in crate::store::human) fn receive_secret_view(
        &self,
        peer: &str,
        value: Value,
    ) -> Result<()> {
        if value["scope"] == self.human_scope()
            && self.inbox_link_allowed(peer)
            && let Ok(p) = serde_json::from_value::<Packet>(value["secret_view"].clone())
            && let Err(e) = self.accept_view(peer, p)
            && e.is::<rusqlite::Error>()
        {
            return Err(e);
        }
        Ok(())
    }

    pub(super) fn view_secret(&self, id: &str, key: &str) -> Result<Value> {
        check_key(key)?;
        let entry = self
            .human_entry(id)?
            .filter(|e| !e.deleted)
            .context(UNAVAILABLE)?;
        let card = self.verify_card(&entry)?;
        let deadline = expires(&card.ready)?;
        ensure!(
            deadline > self.timestamp
                && card.route.as_ref().is_some_and(PrivateRoute::viewer)
                && matches!(card.state, EntryState::Pending | EntryState::Installed),
            UNAVAILABLE
        );
        self.check_destination(&card.ready, card.route.as_ref())?;
        let local = self.identity.node.id();
        let origin = &card.ready.collector.node_id;
        ensure!(
            origin == local || self.inbox_link_allowed(origin),
            UNAVAILABLE
        );
        if let Some((viewer, public, armor)) = self
            .db
            .query_row(
                "SELECT viewer,public_key,armor FROM secret_views WHERE id=?1 AND expires>?2",
                params![id, self.timestamp],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?
        {
            ensure!(viewer == local && public == key, UNAVAILABLE);
            return Ok(json!({"armor":armor}));
        }
        ensure!(card.state == EntryState::Pending, UNAVAILABLE);
        if !self.prompt_connected(&card)? {
            self.request_presence(origin)?;
            return Ok(Value::Null);
        }
        let p = Packet {
            id: id.into(),
            binding: entry.fingerprint.clone(),
            public_key: key.into(),
            armor: None,
        };
        self.db.execute(
            "INSERT INTO secret_views(id,binding,viewer,public_key,expires) VALUES(?1,?2,?3,?4,?5)",
            params![id, p.binding, local, key, deadline],
        )?;
        if origin != local {
            self.send_view(origin, &p)?
        }
        Ok(Value::Null)
    }

    pub(super) fn viewer(
        &self,
        ready: &Ready,
        delivery: Option<(String, String)>,
    ) -> Result<Value> {
        let local = self.identity.node.id();
        ensure!(ready.collector.node_id == local, UNAVAILABLE);
        let id = entry_id(&ready.collector.chat_id, &ready.request_id)?;
        let (card, binding) = self.active_prompt(&id)?;
        ensure!(
            card.ready == *ready && card.route.as_ref().is_some_and(PrivateRoute::viewer),
            UNAVAILABLE
        );
        let claim = self
            .db
            .query_row(
                "SELECT viewer,public_key FROM secret_views
             WHERE id=?1 AND binding=?2 AND expires>?3 AND armor IS NULL",
                params![id, binding, self.timestamp],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((viewer, public_key)) = claim else {
            ensure!(delivery.is_none(), UNAVAILABLE);
            return Ok(Value::Null);
        };
        ensure!(
            viewer == local || self.inbox_link_allowed(&viewer),
            UNAVAILABLE
        );
        let Some((expected, armor)) = delivery else {
            return Ok(json!(public_key));
        };
        ensure!(
            expected == public_key && secret_handoff::valid_armor(armor.as_bytes()),
            UNAVAILABLE
        );
        let packet = Packet {
            id: id.clone(),
            binding,
            public_key,
            armor: Some(armor),
        };
        if viewer == local {
            self.accept_view(local, packet)?;
        } else {
            self.send_view(&viewer, &packet)?;
        }
        // Commit the sealed response and completion together. No future
        // operation may select a different viewer or rerun the command.
        let entry = self.human_entry(&id)?.context(UNAVAILABLE)?;
        self.write_card(
            entry,
            EntryCard {
                state: EntryState::Installed,
                prompt: None,
                ..card
            },
        )?;
        Ok(Value::Bool(true))
    }
}
