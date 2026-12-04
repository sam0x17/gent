use super::*;

impl StoreSession<'_> {
    pub(in crate::store) fn direct_file_offer(
        &mut self,
        who: &Agent,
        recipient: &str,
        request: &str,
        name: &str,
        media: &str,
    ) -> Result<Value> {
        let id = crate::messages::message_id(&who.id, request)?;
        if let Some(saved) = Row::load(self.db, &id)? {
            let b = &saved.binding;
            ensure!(
                saved.direction == "send"
                    && b.sender.chat == who.id
                    && b.recipient.chat == recipient
                    && b.descriptor.name == name
                    && b.descriptor.media_type == media,
                "request_id already used with different direct file offer"
            );
            return Ok(saved.status(&id, self.timestamp));
        }
        requests::admit(request, self.timestamp)?;
        ensure!(
            !self
                .db
                .prepare_cached("SELECT 1 FROM messages WHERE id=?1")?
                .exists([&id])?,
            "request_id already used by another message"
        );
        self.file_capacity()?;
        let (from, _) = self.native_file_principal(&who.id)?;
        let (to, target) = self.native_file_principal(recipient)?;
        ensure!(
            from.node == self.identity.node.id()
                && to.node != from.node
                && self.config.policy.can_open(who, &target)
                && self.chat_floor(&from.node, &to.node).is_some(),
            "direct files require an authorized remote native chat"
        );
        let mut offer = DirectFileOffer {
            version: 1,
            name: name.into(),
            media_type: media.into(),
            bytes: 0,
        };
        validate_descriptor(&offer)?;
        let source = transfer::open_source(self.home, &who.id, name)?;
        offer.bytes = source.bytes;
        let part = FilePart {
            name: name.into(),
            media_type: DIRECT_FILE_OFFER_MEDIA_TYPE.into(),
            data_base64: STANDARD.encode(serde_json::to_vec(&offer)?),
        };
        self.send_message(
            who,
            recipient,
            request,
            format!("Direct file offer: {name}"),
            vec![part],
            SendContext::default(),
        )?;
        let binding = self.direct_file_binding(&self.message(&id)?)?;
        self.db.execute("INSERT INTO direct_file_transfers(message_id,direction,state,peer,binding,size_bytes,deadline,source)
            VALUES(?1,'send','offered',?2,?3,?4,?5,?6)",
            params![id,to.node,serde_json::to_string(&binding)?,offer.bytes.to_string(),binding.offer_expires,serde_json::to_string(&source)?])?;
        checkins::observe(self.db, &id, self.timestamp)?;
        Ok(Row::load(self.db, &id)?
            .context(UNAVAILABLE)?
            .status(&id, self.timestamp))
    }

    fn file_row_for(&self, who: &Agent, id: &str) -> Result<Option<Row>> {
        let row = Row::load(self.db, id)?;
        if let Some(row) = &row {
            ensure!(
                row.local().chat == who.id && row.local().node == self.identity.node.id(),
                UNAVAILABLE
            );
        }
        Ok(row)
    }

    fn received_offer(&self, who: &Agent, id: &str) -> Result<Binding> {
        let message = self.message(id)?;
        ensure!(
            message.recipient == who.id && who.node_id == self.identity.node.id(),
            UNAVAILABLE
        );
        self.direct_file_binding(&message)
    }

    fn save_incoming(&self, id: &str, b: &Binding, state: &str) -> Result<Row> {
        self.file_capacity()?;
        self.db.execute(
            "INSERT INTO direct_file_transfers
            (message_id,direction,state,peer,binding,size_bytes,deadline,reservation,pending_ack)
            VALUES (?1,'receive',?2,?3,?4,?5,?6,?7,?8)",
            params![
                id,
                state,
                b.sender.node,
                serde_json::to_string(b)?,
                b.descriptor.bytes.to_string(),
                self.timestamp + IDLE_SECONDS,
                Uuid::new_v4().to_string(),
                state == "cancelled"
            ],
        )?;
        checkins::observe(self.db, id, self.timestamp)?;
        Row::load(self.db, id)?.context(UNAVAILABLE)
    }

    pub(in crate::store) fn direct_file_accept(&self, who: &Agent, id: &str) -> Result<Value> {
        let row = match self.file_row_for(who, id)? {
            Some(row) => {
                ensure!(
                    row.direction == "receive",
                    "only the recipient may accept an offer"
                );
                if row.state == "accepted" && self.timestamp < row.deadline {
                    self.check_file_grant(&row.binding)?;
                }
                row
            }
            None => self.save_incoming(id, &self.received_offer(who, id)?, "accepted")?,
        };
        Ok(row.status(id, self.timestamp))
    }

    pub(in crate::store) fn direct_file_status(&self, who: &Agent, id: &str) -> Result<Value> {
        if let Some(row) = self.file_row_for(who, id)? {
            let mut status = row.status(id, self.timestamp);
            if matches!(row.state.as_str(), "accepted" | "offered")
                && self.timestamp < row.deadline
                && let Err(reason) = self.check_file_grant(&row.binding)
            {
                status["blocked"] = json!(true);
                status["detail"] = json!(reason.to_string());
            }
            return Ok(status);
        }
        let b = self.received_offer(who, id)?;
        Ok(
            json!({"message_id":id,"direction":"receive","state":"offered","name":b.descriptor.name,
            "media_type":b.descriptor.media_type,"size_bytes":b.descriptor.bytes,"transferred_bytes":0,"expires_at":b.offer_expires}),
        )
    }

    pub(in crate::store) fn direct_file_cancel(&self, who: &Agent, id: &str) -> Result<Value> {
        if let Some(row) = self.file_row_for(who, id)? {
            if matches!(row.state.as_str(), "offered" | "accepted") && self.timestamp < row.deadline
            {
                self.db.execute("UPDATE direct_file_transfers SET state='cancelled',deadline=?2,
                    cleanup=(direction='receive'),pending_ack=(direction='receive') WHERE message_id=?1",
                    params![id,self.timestamp+IDLE_SECONDS])?;
                checkins::observe(self.db, id, self.timestamp)?;
            }
        } else {
            self.save_incoming(id, &self.received_offer(who, id)?, "cancelled")?;
        }
        self.direct_file_status(who, id)
    }
}
