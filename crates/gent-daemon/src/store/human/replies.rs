use super::*;

impl StoreSession<'_> {
    pub(super) fn inbox_sender(&mut self) -> Result<Agent> {
        self.service_agent("human_inbox_credential", "Gent Inbox", "gent-inbox")
    }
    pub(super) fn attachment_text(
        &self,
        sender: &Agent,
        text: String,
        attachments: &[String],
    ) -> Result<String> {
        ensure!(attachments.len() <= 4, "attach at most four files");
        let mut names = Vec::new();
        for id in attachments {
            let grant = self.accessible_file(sender, id)?;
            names.push(grant.descriptor().name.clone());
        }
        if text.trim().is_empty() {
            ensure!(!names.is_empty(), "write a message or attach a file");
            Ok(format!("Attached {}", names.join(", ")))
        } else {
            Ok(text)
        }
    }

    pub(super) fn human_reply(&mut self, action: Action) -> Result<Value> {
        let fingerprint = hash(&serde_json::to_string(&action)?);
        let Action::Reply {
            request_id,
            message_id,
            text,
            answers,
            files,
            attachments,
        } = action
        else {
            unreachable!()
        };
        let parent = self.human_entry(&message_id)?.context(UNAVAILABLE)?;
        if let Some(body)=self.db.query_row("SELECT doc FROM human_items WHERE k GLOB 'm/*' AND json_extract(doc,'$.submission')=?1",[&request_id],|r|r.get::<_,String>(0)).optional()?
            && let Doc::Entry(old)=serde_json::from_str(&body)? {
            ensure!(old.fingerprint==fingerprint,"request ID already used for a different reply");
            return Ok(json!({"message_id":old.id,"duplicate":true,"thread":old.thread}))
        }
        let sender = self.inbox_sender()?;
        let mid = crate::messages::message_id(&sender.id, &request_id)?;
        if let Some(old) = self.human_entry(&mid)? {
            ensure!(
                old.fingerprint == fingerprint,
                "request ID already used for a different reply"
            );
            return Ok(json!({"message_id":mid,"duplicate":true,"thread":old.thread}));
        }
        ensure!(
            !parent.private_entry(),
            "use Gent Secrets private entry for this request"
        );
        ensure!(!parent.deleted, "message was deleted, refresh the thread");
        ensure!(text.len() <= 32768 && !text.contains('\0'), "invalid reply");
        let closed = self.human_doc(&format!("closed/{message_id}"))?.is_some();
        ensure!(
            (answers.is_empty() && files.is_empty()) || (parent.question && !closed),
            "question already answered or withdrawn, refresh the thread"
        );
        let (text, file_ids) = if attachments.is_empty() {
            forms::render(self, &sender, &parent.fields, &text, &answers, &files)?
        } else {
            ensure!(
                answers.is_empty() && files.is_empty(),
                "attach files to a free-text reply or complete the form separately"
            );
            let body = self.attachment_text(&sender, text, &attachments)?;
            (body, attachments)
        };
        let target = self.get_agent(&parent.chat)?;
        ensure!(
            !target.revoked && self.state.may_exchange_data(&target.node_id),
            UNAVAILABLE
        );
        let summary = parent.text.chars().take(800).collect::<String>();
        let body = format!(
            "Gent Inbox reply in thread {} to {}. To continue this thread, call gent_reply on this message. For a structured question use gent_user_post with reply_to=\"{}\". Quoted context: {}\n\nReply:\n{}",
            parent.thread,
            message_id,
            mid,
            serde_json::to_string(&summary)?,
            text
        );
        let result = self.send(
            &sender,
            &parent.chat,
            &request_id,
            body,
            vec![],
            SendContext {
                file_ids,
                ..Default::default()
            },
        )?;
        let msg = self.message(&mid)?;
        let reply = Entry {
            card: None,
            deleted: false,
            id: mid,
            thread: parent.thread.clone(),
            chat: parent.chat.clone(),
            name: parent.name.clone(),
            at: self.timestamp,
            user: true,
            question: false,
            text,
            tags: parent.tags.clone(),
            fields: vec![],
            reply_to: Some(message_id.clone()),
            fingerprint,
            submission: Some(request_id),
            attachments: msg.attachments,
        };
        self.human_put(Doc::Entry(Box::new(reply)))?;
        if parent.question && !closed {
            self.human_put(Doc::Closed {
                id: message_id.clone(),
                chat: parent.chat.clone(),
                reason: Reason::Answered,
            })?;
        }
        // A free-text reply to an already answered question can complete
        // a later manual follow-up without reopening its structured form.
        if parent.question
            && closed
            && self
                .db
                .prepare_cached("SELECT 1 FROM human_handling WHERE id=?1 AND handled=0")?
                .exists([&message_id])?
        {
            self.write_handling(message_id.clone(), true)?;
        }
        self.human_put(Doc::Read { id: message_id })?;
        self.sync_human()?;
        let mut result = result;
        result["thread"] = json!(parent.thread);
        Ok(result)
    }
    // This runs only at the recipient after normal exchange admission. Bind
    // to the actual parent, never a display name, provider or quoted prefix.
    pub(in crate::store) fn inbox_follow_up(&self, m: &Message) -> Result<()> {
        let Some(mid) = &m.reply_to else {
            return Ok(());
        };
        let Some(parent) = self.human_entry(mid)? else {
            return Ok(());
        };
        if !parent.user
            || parent.chat != m.sender
            || self.message(mid)?.sender != m.recipient
            || self
                .authorize_registration_admin(self.identity.node.id())
                .is_err()
        {
            return Ok(());
        }
        let sender = self.get_agent(&m.sender)?;
        let mut text: String = m
            .text
            .chars()
            .map(|c| {
                if c.is_control() && !matches!(c, '\n' | '\t') {
                    '�'
                } else {
                    c
                }
            })
            .collect();
        if text.trim().is_empty() {
            text = "Attachment reply".into();
        }
        if text.len() > 32768 {
            text.truncate(text.floor_char_boundary(32760));
            text.push('…');
        }
        let doc = Doc::Entry(Box::new(Entry {
            card: None,
            deleted: false,
            id: m.id.clone(),
            thread: parent.thread,
            chat: sender.id,
            name: sender.name,
            at: m.created_at,
            user: false,
            question: false,
            text,
            tags: self.enrollment(&m.sender)?.tags,
            fields: vec![],
            reply_to: Some(mid.clone()),
            fingerprint: hash(&m.id),
            submission: None,
            attachments: m.attachments.clone(),
        }));
        if self.replica_result(self.human_put(doc))?.is_none() {
            return Ok(());
        }
        self.sync_human()?;
        self.acknowledge(&self.get_agent(&m.recipient)?, &m.id)?;
        Ok(())
    }
    pub(in crate::store) fn human_received(&self, mid: &str) -> Result<()> {
        if self.human_entry(mid)?.is_some_and(|e| e.user)
            && self.human_doc(&format!("received/{mid}"))?.is_none()
        {
            self.replica_result(self.human_put(Doc::Received {
                id: mid.to_owned(),
                receipt: None,
            }))?;
            self.sync_human()?;
        }
        Ok(())
    }
}
