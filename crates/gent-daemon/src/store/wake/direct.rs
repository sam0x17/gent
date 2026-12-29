//! Direct native delivery and exactly one recorded response per dispatched turn.
//! Host execution remains outside this journal; recovery only reads host results.
use super::*;
use gent_protocol::wake::{DirectTurnEvidence, DirectWake, PromptFormat, WakeDelivery};

const MAX_PENDING: usize = 512;

fn automatic_reply(target: &WakeTarget, message: &Message) -> bool {
    !matches!(target, WakeTarget::Quip { .. })
        && message
            .relay
            .as_ref()
            .is_some_and(|r| r.kind == RelayMessageKind::Request)
}

impl StoreSession<'_> {
    /// A second dispatch reporting the same native turn, at submission or
    /// observation, makes attribution ambiguous even before it finishes.
    pub(in crate::store) fn direct_turn_evidence(
        &self,
        who: &Agent,
        thread: uuid::Uuid,
        turn: uuid::Uuid,
        completed_relay: bool,
    ) -> Result<Value> {
        Ok(json!(
            self.direct_inputs(who, thread, turn, completed_relay, 1)?
                .pop()
        ))
    }

    pub(in crate::store) fn direct_inputs(
        &self,
        who: &Agent,
        thread: uuid::Uuid,
        turn: uuid::Uuid,
        completed_relay: bool,
        limit: usize,
    ) -> Result<Vec<DirectTurnEvidence>> {
        ensure!(!turn.is_nil(), "invalid native turn");
        let target = WakeTarget::Codex {
            thread_id: thread.to_string(),
        };
        let turn = turn.to_string();
        if self
            .db
            .prepare_cached("SELECT 1 FROM restore_fenced_wake_turns WHERE agent=?1 AND turn=?2")?
            .exists(params![who.id, turn])?
        {
            return Ok(Vec::new());
        }
        // Include disputed submissions. Filtering by target or finished state here
        // could silently hide an additional input when comparing the whole set.
        let mut query = self.db.prepare(
            "SELECT message_id FROM wake_dispatches WHERE agent=?1
             AND (?4 OR (json_extract(payload,'$.target.host')='codex'
                  AND json_extract(payload,'$.target.thread_id')=?5 AND json_type(payload,'$.direct')='object'))
             AND (json_extract(payload,'$.submission_id')=?2
                  OR json_extract(payload,'$.direct.turn_id')=?2) LIMIT ?3",
        )?;
        let mut rows = query.query(params![
            who.id,
            turn,
            limit + 1,
            limit > 1,
            thread.to_string()
        ])?;
        let mut inputs = Vec::new();
        while let Some(row) = rows.next()? {
            if inputs.len() == limit {
                return Ok(Vec::new());
            }
            let message: String = row.get(0)?;
            let record = self.wake_record(&message)?.context(UNAVAILABLE)?;
            let Some(direct) = record.direct else {
                return Ok(Vec::new());
            };
            if record.agent != who.id
                || record.target != target
                || direct.turn_id.as_ref() != Some(&turn)
                || record.state != WakeState::Submitted
                || record.submission_id.as_ref() != Some(&turn)
                || record.inbox_seen_at.is_none()
                || record.updated_at > self.timestamp
                || (!completed_relay && !direct.finished)
                || (completed_relay && !self.completed_relay(&message, &who.id)?)
            {
                return Ok(Vec::new());
            }
            inputs.push(DirectTurnEvidence {
                attempt_id: record.attempt_id,
                input_hash: direct.input_hash,
            });
        }
        Ok(inputs)
    }

    // A steer shares its native turn with another input. The collector leaves
    // its final answer to the explicit relay responder. Verify that responder's
    // durable completion even when the native direct-reply flag is unset.
    fn completed_relay(&self, request: &str, agent: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare(
                "SELECT 1 FROM relay_turns r JOIN messages m ON m.id=r.final_message
             WHERE r.id=?1 AND r.target=?2 AND r.cancel_message IS NULL AND r.closed_reason IS NULL
             AND m.sender=r.target AND m.recipient=r.intermediary
             AND json_extract(m.payload,'$.relay.kind')='complete'
             AND json_extract(m.payload,'$.relay.turn_id')=r.id",
            )?
            .exists(params![request, agent])?)
    }

    fn direct_record(
        &self,
        who: &Agent,
        message: &str,
        attempt: &str,
        host: &WakeTarget,
    ) -> Result<WakeRecord> {
        id(attempt)?;
        target(host)?;
        let record = self.wake_record(message)?.context(UNAVAILABLE)?;
        ensure!(
            record.agent == who.id
                && record.attempt_id == attempt
                && &record.target == host
                && record.direct.is_some(),
            UNAVAILABLE
        );
        Ok(record)
    }

    fn direct_delivery(&self, target: &WakeTarget, mut message: Message) -> Result<WakeDelivery> {
        let automatic_reply = automatic_reply(target, &message);
        // File bytes stay in Gent; host wake bodies carry only attachment metadata.
        for file in &mut message.files {
            file.data_base64.clear();
        }
        Ok(WakeDelivery {
            sender: self.get_agent(&message.sender)?,
            message,
            automatic_reply,
        })
    }

    /// Quip durably accepts the exact mail before its model runs. Keep this
    /// evidence separate from inbox observation, acknowledgment and work.
    pub(in crate::store) fn note_quip_job_receipt(&self, record: &WakeRecord) -> Result<bool> {
        let Some(direct) = &record.direct else {
            return Ok(false);
        };
        if !matches!(record.target, WakeTarget::Quip { .. })
            || record.state != WakeState::Submitted
            || record.submission_id.as_deref() != Some(&record.message_id)
        {
            return Ok(false);
        }
        // Use the scheduler's actual occurrence, never a display name or prompt prefix.
        let scheduled = self
            .db
            .prepare_cached(
                "SELECT 1 FROM wake_jobs j JOIN agents a ON a.id=j.agent
             JOIN messages m ON m.id=j.last_message_id AND m.recipient=j.agent
             WHERE j.last_message_id=?1 AND j.agent=?2 AND a.provider='quip'
             AND NOT EXISTS(SELECT 1 FROM restore_fenced_wakes WHERE message=m.id)",
            )?
            .exists(params![record.message_id, record.agent])?;
        if !scheduled {
            return Ok(false);
        }
        let message = self.message(&record.message_id)?;
        let delivery = self.direct_delivery(&record.target, message)?;
        // A NUL in the prompt makes Quip receive only an inbox lookup
        // instruction. That receipt cannot establish delivery of the body.
        if delivery
            .recorded_prompt(&record.target, |p| hash(p) == direct.input_hash)
            .is_none_or(|(_, prompt)| prompt == delivery.quip_inbox_prompt())
        {
            return Ok(false);
        }
        self.db.execute(
            "INSERT OR IGNORE INTO quip_job_receipts(message_id) VALUES(?1)",
            [&record.message_id],
        )?;
        Ok(true)
    }

    pub(in crate::store) fn wake_direct_claim(
        &self,
        who: &Agent,
        message: &str,
        attempt: &str,
        host: WakeTarget,
        format: PromptFormat,
    ) -> Result<Value> {
        // Quip replies through Gent tools. Even a claim with omitted format
        // fields must bind a prompt that gives the explicit reply instruction.
        let format = match (&host, format) {
            (WakeTarget::Quip { .. }, PromptFormat::Legacy) => PromptFormat::ReplyExpectation,
            _ => format,
        };
        if format == PromptFormat::FileCheckin {
            ensure!(self.is_checkin(message)?, UNAVAILABLE);
        }
        let source = self.message(message)?;
        if source
            .relay
            .as_ref()
            .is_some_and(|r| r.kind == RelayMessageKind::Request)
        {
            // A manually started/completed action must not be replayed by a late wake.
            ensure!(
                self.work_status(who, message)?["record"].is_null(),
                "message has recorded work; reconcile before native delivery"
            );
        }
        // Bound recovery independently of hourly throughput. Completed intake
        // frees capacity; an uncertain submission is never discarded to admit work.
        if self.wake_record(message)?.is_none() {
            let pending: usize = self.db.query_row(
                "SELECT COUNT(*) FROM wake_dispatches w JOIN messages m ON m.id=w.message_id
                 WHERE w.agent=?1 AND json_extract(w.payload,'$.direct.finished')=0
                 AND json_extract(m.payload,'$.expires_at')>?2
                 AND NOT EXISTS(SELECT 1 FROM quip_job_receipts q WHERE q.message_id=w.message_id)
                 AND ((json_extract(m.payload,'$.relay.kind')='request'
                       AND json_extract(w.payload,'$.target.host')!='quip')
                      OR json_extract(w.payload,'$.inbox_seen_at') IS NULL)",
                params![who.id, self.timestamp],
                |r| r.get(0),
            )?;
            ensure!(
                pending < MAX_PENDING,
                "too many unresolved native deliveries; leave messages pending"
            );
        }
        let mut result = self.wake_claim(who, message, attempt, host)?;
        if result["may_submit"] != true {
            return Ok(result);
        }
        let mut record = self.wake_record(message)?.context(UNAVAILABLE)?;
        let request = self.request_ids(1)?["request_ids"][0]
            .as_str()
            .context("missing reply request ID")?
            .to_owned();
        let delivery = self.direct_delivery(&record.target, source)?;
        record.direct = Some(DirectWake {
            input_hash: hash(&delivery.host_prompt(&record.target, format)),
            reply_request_id: request,
            turn_id: None,
            finished: false,
            response_hash: None,
            response_message_id: None,
        });
        self.wake_write(&record)?;
        result["record"] = json!(record);
        result["delivery"] = json!(delivery);
        result["explicit_reply_prompt"] = json!(format != PromptFormat::Legacy);
        Ok(result)
    }

    pub(in crate::store) fn wake_direct_read(
        &self,
        who: &Agent,
        message: &str,
        attempt: &str,
        host: &WakeTarget,
    ) -> Result<Value> {
        let record = self.direct_record(who, message, attempt, host)?;
        let delivery = self.eligible_direct_delivery(&record)?;
        let mut result = json!({"record":record,"eligible":delivery.is_some()});
        if let Some((delivery, format, prompt)) = delivery {
            // Local adapter metadata only. Keep the wire message, strict
            // WakeDelivery schema and the bytes bound at claim time unchanged.
            if matches!(host, WakeTarget::Quip { .. })
                && self.is_scheduled_quip_wake(who, &delivery, &prompt)?
            {
                result["scheduled_wake"] = json!(true);
            }
            result["delivery"] = json!(delivery);
            result["explicit_reply_prompt"] = json!(format != PromptFormat::Legacy);
        }
        Ok(result)
    }

    fn is_scheduled_quip_wake(
        &self,
        who: &Agent,
        delivery: &WakeDelivery,
        prompt: &str,
    ) -> Result<bool> {
        let message = &delivery.message;
        if who.provider != "quip"
            || who.node_id != self.identity.node.id()
            || delivery.sender.node_id != who.node_id
            || message.relay.is_some()
            || message.reply_to.is_some()
            || prompt == delivery.quip_inbox_prompt()
        {
            return Ok(false);
        }
        Ok(self
            .db
            .prepare_cached(
                "SELECT 1 FROM quip_scheduled_wakes
                 WHERE message_id=?1 AND sender=?2 AND recipient=?3",
            )?
            .exists(params![message.id, delivery.sender.id, who.id])?)
    }

    fn eligible_direct_delivery(
        &self,
        record: &WakeRecord,
    ) -> Result<Option<(WakeDelivery, PromptFormat, String)>> {
        let message = self.message(&record.message_id)?;
        if !self.wake_eligible(record, &message)? {
            return Ok(None);
        }
        let delivery = self.direct_delivery(&record.target, message)?;
        let direct = record.direct.as_ref().context(UNAVAILABLE)?;
        Ok(delivery
            .recorded_prompt(&record.target, |p| hash(p) == direct.input_hash)
            .map(|(format, prompt)| (delivery, format, prompt)))
    }

    /// Quip can deduplicate by session and Gent message ID across a lost native
    /// response. Advertise the bound chat only while its exact input is eligible.
    pub(super) fn retryable_quip_agents(&self, after: &str) -> Result<BTreeSet<String>> {
        let mut stmt = self.db.prepare(
            "SELECT w.agent,w.message_id FROM wake_dispatches w JOIN agents a ON a.id=w.agent
             JOIN messages m ON m.id=w.message_id AND m.recipient=w.agent
             WHERE w.agent>?1 AND a.node_id=?2 AND a.revoked=0 AND m.acknowledged=0
               AND json_extract(w.payload,'$.target.host')='quip' AND json_extract(w.payload,'$.state')='uncertain'
               AND json_extract(w.payload,'$.direct.finished')=0 AND json_extract(w.payload,'$.inbox_seen_at') IS NULL
               AND json_extract(m.payload,'$.expires_at')>?3
               AND NOT EXISTS(SELECT 1 FROM restore_fenced_wakes f WHERE f.message=w.message_id)
             ORDER BY w.agent",
        )?;
        let mut rows = stmt.query(params![after, self.identity.node.id(), self.timestamp])?;
        let mut agents = BTreeSet::new();
        while let Some(row) = rows.next()? {
            let agent = row.get_ref(0)?.as_str()?;
            if agents.contains(agent) {
                continue;
            }
            let record = self
                .wake_record(row.get_ref(1)?.as_str()?)?
                .context(UNAVAILABLE)?;
            if self.eligible_direct_delivery(&record)?.is_some() {
                agents.insert(agent.to_owned());
                if agents.len() > PENDING_AGENT_PAGE {
                    break;
                }
            }
        }
        Ok(agents)
    }

    pub(in crate::store) fn wake_direct_pending(
        &self,
        who: &Agent,
        host: &WakeTarget,
    ) -> Result<Value> {
        target(host)?;
        let mut query = self.db.prepare("SELECT w.message_id FROM wake_dispatches w JOIN messages m ON m.id=w.message_id WHERE w.agent=?1 AND json_extract(w.payload,'$.direct.finished')=0
            AND NOT EXISTS(SELECT 1 FROM restore_fenced_wakes f WHERE f.message=w.message_id)
            AND NOT EXISTS(SELECT 1 FROM quip_job_receipts q WHERE q.message_id=w.message_id)
            ORDER BY w.claimed_at,w.message_id")?;
        let mut pending = Vec::new();
        for id in query.query_map([&who.id], |r| r.get::<_, String>(0))? {
            let id = id?;
            let record = self.wake_record(&id)?.context(UNAVAILABLE)?;
            let message = self.message(&id)?;
            if &record.target == host && self.deliverable(&message)? {
                let automatic_reply = automatic_reply(host, &message);
                // A manual inbox read already delivered an ordinary message.
                // Keep its dispatch evidence, but do not repeatedly scan native
                // history for a queued input the chat has already handled.
                if !automatic_reply && record.inbox_seen_at.is_some() {
                    continue;
                }
                pending.push(json!({"record":record,"automatic_reply":automatic_reply}));
                // Claim admission bounds this metadata-only page. No message
                // bodies are copied and uncertain evidence remains retained.
                ensure!(
                    pending.len() <= MAX_PENDING,
                    "too many live direct dispatches"
                );
            }
        }
        Ok(json!({"pending":pending}))
    }

    pub(in crate::store) fn wake_direct_observe(
        &self,
        who: &Agent,
        message_id: &str,
        attempt: &str,
        host: &WakeTarget,
        turn: &str,
    ) -> Result<Value> {
        id(turn)?;
        let mut record = self.direct_record(who, message_id, attempt, host)?;
        let direct = record.direct.as_mut().unwrap();
        if let Some(previous) = &direct.turn_id {
            ensure!(previous == turn, "native turn changed");
        }
        let message = self.message(message_id)?;
        ensure!(
            message.recipient == who.id && self.deliverable(&message)?,
            UNAVAILABLE
        );
        direct.turn_id = Some(turn.into());
        let acknowledge = message.files.is_empty();
        if !automatic_reply(host, &message) {
            direct.finished = true;
        }
        if record.submission_id.is_none() {
            record.submission_id = Some(turn.into());
            record.state = WakeState::Submitted;
        }
        record.inbox_seen_at.get_or_insert(self.timestamp);
        record.updated_at = self.timestamp;
        self.wake_write(&record)?;
        if acknowledge {
            self.acknowledge(who, message_id)?;
        }
        Ok(json!({"observed":true}))
    }

    pub(in crate::store) fn wake_direct_complete(
        &mut self,
        who: &Agent,
        message: &str,
        attempt: &str,
        host: &WakeTarget,
        answer: (&str, String),
    ) -> Result<Value> {
        let (turn, text) = answer;
        id(turn)?;
        ensure!(
            text.len() <= MAX_TEXT_BYTES,
            "native response exceeds message limit"
        );
        let hash = hash(&text);
        let mut record = self.direct_record(who, message, attempt, host)?;
        let direct = record.direct.as_mut().unwrap();
        ensure!(
            direct.turn_id.as_deref() == Some(turn),
            "response belongs to another native turn"
        );
        if direct.finished {
            if let Some(saved) = &direct.response_hash {
                ensure!(*saved == hash, "native response changed on retry");
            }
            return Ok(
                json!({"finished":true,"message_id":direct.response_message_id,"duplicate":true}),
            );
        }
        let root = self.relay_root(message)?;
        ensure!(
            root.recipient == who.id && self.deliverable(&root)?,
            UNAVAILABLE
        );
        let (finished, cancelled, closed) = self.relay_turn_flags(message)?;
        if finished.is_none() && closed.is_none() {
            let result = self.relay_respond(
                who,
                message,
                &direct.reply_request_id,
                (text, vec![], vec![]),
                if cancelled.is_some() {
                    RelayResponseKind::Cancelled
                } else {
                    RelayResponseKind::Complete
                },
            )?;
            direct.response_message_id = result["message_id"].as_str().map(str::to_owned);
        }
        self.acknowledge(who, message)?;
        direct.response_hash = Some(hash);
        direct.finished = true;
        record.updated_at = self.timestamp;
        self.wake_write(&record)?;
        Ok(json!({"finished":true,"message_id":record.direct.unwrap().response_message_id}))
    }
}
