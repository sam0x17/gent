//! One owner submission, separate Gent exchanges. The enclosing store
//! transaction admits the whole batch or leaves every recipient untouched.
use super::*;

impl StoreSession<'_> {
    pub(super) fn human_send(&mut self, action: Action) -> Result<Value> {
        let fingerprint = hash(&serde_json::to_string(&action)?);
        let Action::Send {
            request_id,
            tag,
            expected,
            recipients,
            text,
            attachments,
        } = action
        else {
            unreachable!()
        };
        ensure!(!recipients.is_empty(), "no chats assigned to this room");
        // A retry can arrive after enrollment changed, including on another
        // Inbox replica. Never expand an old submission into a new audience.
        let mut ids = BTreeMap::new();
        {
            let mut q = self.db.prepare("SELECT doc FROM human_items WHERE k GLOB 'm/*' AND json_extract(doc,'$.submission')=?1")?;
            for row in q.query_map([&request_id], |r| r.get::<_, String>(0))? {
                let Doc::Entry(e) = serde_json::from_str(&row?)? else {
                    anyhow::bail!("invalid submission")
                };
                ensure!(
                    e.fingerprint == fingerprint,
                    "request ID already used for a different message"
                );
                ids.insert(e.chat, e.id);
            }
        }
        if !ids.is_empty() {
            ensure!(
                ids.keys().eq(recipients.iter()),
                "room send still syncing, retry the same message"
            );
            return Ok(json!({"messages":ids,"duplicate":true}));
        }
        requests::admit(&request_id, self.timestamp)?;
        ensure!(
            text.len() <= 32768 && !text.contains('\0'),
            "invalid message"
        );
        let catalog = self.tag_catalog()?;
        ensure!(
            tag != "general"
                && tag != "all-messages"
                && catalog.versions.get(&tag) == Some(&expected),
            "room changed, reopen it to review the recipients"
        );
        let (single, shared) = catalog.filter(&tag)?;
        let members = catalog
            .chats
            .iter()
            .filter(|(id, c)| {
                c.active()
                    && single
                        .as_ref()
                        .map_or_else(|| c.tags.contains(&tag), |chat| chat == *id)
            })
            .map(|(id, _)| id);
        ensure!(
            members.eq(recipients.iter()),
            "room membership changed, review the recipients before sending"
        );
        let sender = self.inbox_sender()?;
        let text = self.attachment_text(&sender, text, &attachments)?;
        for chat in recipients {
            let target = self.get_agent(&chat)?;
            ensure!(
                !target.revoked
                    && !gent_protocol::directory::service_provider(&target.provider)
                    && self.state.may_exchange_data(&target.node_id),
                UNAVAILABLE
            );
            let tags = match &shared {
                Some(key) => vec![key.clone()],
                None => catalog.resolve(&catalog.chats[&chat].tags)?,
            };
            let delivery = if ids.is_empty() {
                request_id.clone()
            } else {
                Uuid::new_v7(uuid::Timestamp::from_unix(
                    uuid::NoContext,
                    self.timestamp as u64,
                    0,
                ))
                .to_string()
            };
            let mid = crate::messages::message_id(&sender.id, &delivery)?;
            self.send(
                &sender,
                &chat,
                &delivery,
                format!("User message via Gent Inbox #{tag}. Reply directly with gent_reply to continue with the user.\n\n{text}"),
                vec![],
                SendContext {file_ids: attachments.clone(), ..Default::default()},
            )?;
            let msg = self.message(&mid)?;
            self.human_put(Doc::Entry(Box::new(Entry {
                deleted: false,
                id: mid.clone(),
                thread: mid.clone(),
                chat: chat.clone(),
                name: target.name,
                at: self.timestamp,
                user: true,
                question: false,
                text: text.clone(),
                tags,
                fields: vec![],
                reply_to: None,
                fingerprint: fingerprint.clone(),
                submission: Some(request_id.clone()),
                attachments: msg.attachments,
            })))?;
            ids.insert(chat, mid);
        }
        self.sync_human()?;
        Ok(json!({"messages":ids,"duplicate":false}))
    }
}
