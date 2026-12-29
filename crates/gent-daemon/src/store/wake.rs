//! A committed claim can authorize one host-input submission. Its retries only
//! return evidence. No operation here invokes a host or grants execution rights.
use super::*;
use gent_protocol::wake::{WakeRecord, WakeState, WakeTarget};

mod checkins;
mod direct;
pub(super) mod retention;

const MAX_RECORDS: u64 = 16_384;
const RECORD_BYTES: usize = 2048;
const AGENT_HOURLY_LIMIT: u64 = 720;
const NODE_HOURLY_LIMIT: u64 = 7200;
const MIN_INTERVAL: i64 = 5;
const PENDING_AGENT_PAGE: usize = 128;

pub(super) fn schema(db: &Connection) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let version: Option<String> = tx
        .query_row(
            "SELECT value FROM metadata WHERE key='wake_journal_version'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let tables: u64 = tx.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name='wake_dispatches'",
        [],
        |r| r.get(0),
    )?;
    if let Some(version) = version {
        ensure!(
            version == "1" && tables == 1,
            "wake journal is missing or unsupported; do not repeat uncertain dispatches"
        );
    } else {
        ensure!(
            tables == 0,
            "unversioned wake journal; refusing to recreate it"
        );
        tx.execute_batch(
            "CREATE TABLE wake_dispatches (
            message_id TEXT PRIMARY KEY, agent TEXT NOT NULL REFERENCES agents(id),
            attempt_id TEXT NOT NULL UNIQUE, claimed_at INTEGER NOT NULL,
            payload TEXT NOT NULL CHECK(length(CAST(payload AS BLOB))<=2048));
            CREATE INDEX wake_dispatch_budget ON wake_dispatches(claimed_at,agent);
            INSERT INTO metadata(key,value) VALUES('wake_journal_version','1');",
        )?;
    }
    tx.execute(
        "CREATE INDEX IF NOT EXISTS wake_dispatch_agent ON wake_dispatches(agent)",
        [],
    )?;
    tx.execute(
        "CREATE INDEX IF NOT EXISTS wake_uncertain_quip ON wake_dispatches(agent, message_id)
         WHERE json_extract(payload,'$.target.host')='quip' AND json_extract(payload,'$.state')='uncertain'
           AND json_extract(payload,'$.direct.finished')=0 AND json_extract(payload,'$.inbox_seen_at') IS NULL",
        [],
    )?;
    checkins::schema(&tx)?;
    tx.commit()?;
    Ok(())
}

fn id(value: &str) -> Result<()> {
    let parsed = uuid::Uuid::parse_str(value).context("invalid wake identifier")?;
    ensure!(
        !parsed.is_nil() && parsed.to_string() == value,
        "invalid wake identifier"
    );
    Ok(())
}

fn target(value: &WakeTarget) -> Result<()> {
    match value {
        WakeTarget::Codex { thread_id } => id(thread_id),
        WakeTarget::ClaudeCode { session_id } | WakeTarget::Quip { session_id } => id(session_id),
    }
}

fn limits() -> Value {
    json!({"records":MAX_RECORDS,"bytes_per_record":RECORD_BYTES,
        "claims_per_agent_per_hour":AGENT_HOURLY_LIMIT,"claims_per_node_per_hour":NODE_HOURLY_LIMIT,
        "minimum_agent_interval_seconds":MIN_INTERVAL})
}

pub(super) fn record(db: &Connection, message_id: &str) -> Result<Option<WakeRecord>> {
    id(message_id)?;
    let row: Option<(String, String, i64, String)> = db
        .query_row(
            "SELECT agent,attempt_id,claimed_at,payload FROM wake_dispatches WHERE message_id=?1",
            [message_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    row.map(|(agent, attempt, claimed, payload)| {
        ensure!(payload.len() <= RECORD_BYTES, "oversized wake record");
        let record: WakeRecord = serde_json::from_str(&payload)?;
        id(&record.agent)?;
        id(&record.attempt_id)?;
        target(&record.target)?;
        if let Some(direct) = &record.direct {
            id(&direct.reply_request_id)?;
            ensure!(
                direct.input_hash.len() == 64
                    && direct.input_hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid direct input hash"
            );
            if let Some(turn) = &direct.turn_id {
                id(turn)?;
            }
            if let Some(message) = &direct.response_message_id {
                id(message)?;
            }
            ensure!(
                direct
                    .response_hash
                    .as_ref()
                    .is_none_or(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())),
                "invalid direct response hash"
            );
            ensure!(
                !direct.finished || direct.turn_id.is_some(),
                "direct completion has no native turn"
            );
        }
        if let Some(submission) = &record.submission_id {
            id(submission)?;
        }
        ensure!(
            record.message_id == message_id
                && record.agent == agent
                && record.attempt_id == attempt
                && record.claimed_at == claimed
                && record.claimed_at >= 0
                && record.updated_at >= record.claimed_at
                && record
                    .inbox_seen_at
                    .is_none_or(|at| at >= claimed && at <= record.updated_at)
                && (record.state == WakeState::Submitted) == record.submission_id.is_some(),
            "inconsistent wake record; do not repeat uncertain dispatches"
        );
        Ok(record)
    })
    .transpose()
}

/// Local lookup hint shared with version-one native binding records. Neither
/// the credential nor the verifier used to authenticate it leaves the store.
pub fn wake_binding_tag(credential_hash: &str) -> String {
    hash(&format!("gent-wake-binding-v1:{credential_hash}"))
}

impl StoreSession<'_> {
    pub(in crate::store) fn check_wake_budget(&self, agent: &str) -> Result<()> {
        let (node_count, agent_count, last): (u64, u64, Option<i64>) = self.db.query_row(
            "SELECT COUNT(*),COALESCE(SUM(agent=?1),0),MAX(CASE WHEN agent=?1 THEN claimed_at END)
             FROM (SELECT agent,claimed_at FROM wake_dispatches WHERE claimed_at>?2
             UNION ALL SELECT agent,claimed_at FROM wake_spawn_budget WHERE claimed_at>?2)",
            params![agent, self.timestamp - 3600],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        ensure!(
            node_count < NODE_HOURLY_LIMIT
                && agent_count < AGENT_HOURLY_LIMIT
                && last.is_none_or(|at| self.timestamp - at >= MIN_INTERVAL),
            "wake budget exhausted; leave messages pending"
        );
        Ok(())
    }

    pub(super) fn wake_pending_agents(
        &self,
        after: Option<&str>,
        include_submitted_replies: bool,
    ) -> Result<Value> {
        if let Some(after) = after {
            id(after)?;
        }
        let local_floor = self
            .state
            .data_revision_floor(self.identity.node.id())
            .context(UNAVAILABLE)?;
        let floors = (self.state.state().suspension_generation > 0)
            .then(|| {
                let active: BTreeMap<_, _> = self
                    .state
                    .state()
                    .nodes
                    .keys()
                    .filter_map(|id| self.state.data_revision_floor(id).map(|floor| (id, floor)))
                    .collect();
                serde_json::to_string(&active)
            })
            .transpose()?;
        let quip_agents = self.retryable_quip_agents(after.unwrap_or(""))?;
        let mut statement = self.db.prepare(
            "WITH eligible AS NOT MATERIALIZED (
                SELECT m.* FROM messages m WHERE NOT EXISTS(
                    SELECT 1 FROM restore_uncertain_messages WHERE message=m.id) AND (?5 IS NULL OR EXISTS(
                    SELECT 1 FROM agents sender JOIN json_each(?5) f ON f.key=sender.node_id
                    LEFT JOIN message_admissions stamp ON stamp.message=m.id
                    WHERE sender.id=m.sender AND COALESCE(stamp.revision,0)>=MAX(?6,f.value))))
             SELECT a.id,a.credential_hash,
                EXISTS(SELECT 1 FROM eligible m WHERE m.recipient=a.id AND m.acknowledged=0
                    AND json_extract(m.payload,'$.expires_at')>?2
                    AND NOT EXISTS(SELECT 1 FROM wake_dispatches w WHERE w.message_id=m.id)
                    AND NOT EXISTS(SELECT 1 FROM direct_file_quiet_checkins q WHERE q.notice_id=m.id AND q.quiet_at<=?2)) AS fresh,
                CASE WHEN ?4 THEN (
                    SELECT r.id FROM relay_turns r JOIN wake_dispatches w ON w.message_id=r.id
                    JOIN eligible m ON m.id=r.id WHERE r.target=a.id AND w.agent=a.id
                    AND r.final_message IS NULL AND r.closed_reason IS NULL
                    AND json_extract(m.payload,'$.expires_at')>?2
                    AND json_extract(w.payload,'$.target.host')='codex'
                    AND json_extract(w.payload,'$.state')='submitted'
                    AND json_extract(w.payload,'$.direct.finished')=0 ORDER BY r.rowid LIMIT 1
                ) END AS submitted
             FROM agents a WHERE a.node_id=?1 AND a.revoked=0 AND a.id>?3
             AND (fresh OR submitted IS NOT NULL OR a.id IN (SELECT value FROM json_each(?7)))
             ORDER BY a.id LIMIT ?8",
        )?;
        let mut rows = statement.query(params![
            self.identity.node.id(),
            self.timestamp,
            after.unwrap_or(""),
            include_submitted_replies,
            floors,
            local_floor,
            serde_json::to_string(&quip_agents)?,
            PENDING_AGENT_PAGE + 1
        ])?;
        let mut agents = Vec::new();
        let mut binding_tags = BTreeMap::new();
        let mut submitted_replies = BTreeMap::new();
        let mut next = None;
        while let Some(row) = rows.next()? {
            if binding_tags.len() == PENDING_AGENT_PAGE {
                next = binding_tags
                    .last_key_value()
                    .map(|(id, _)| String::clone(id));
                break;
            }
            let id: String = row.get(0)?;
            binding_tags.insert(id.clone(), wake_binding_tag(row.get_ref(1)?.as_str()?));
            if row.get::<_, bool>(2)? || quip_agents.contains(&id) {
                agents.push(id.clone());
            }
            if let Some(message) = row.get::<_, Option<String>>(3)? {
                submitted_replies.insert(id, message);
            }
        }
        let mut page = json!({"agents":agents,"next":next,"binding_tags":binding_tags});
        // A commit can wake the host again inside its minimum interval.
        // Advertise the remaining time for new claims only. Retrying a
        // previously granted Quip claim never consumes another claim.
        if !agents.is_empty() {
            let mut recent = self.db.prepare_cached(
                "SELECT agent,MAX(claimed_at) FROM (
                    SELECT agent,claimed_at FROM wake_dispatches WHERE claimed_at>?1
                    UNION ALL SELECT agent,claimed_at FROM wake_spawn_budget WHERE claimed_at>?1
                ) GROUP BY agent",
            )?;
            let mut rows = recent.query([self.timestamp - MIN_INTERVAL])?;
            while let Some(row) = rows.next()? {
                let agent = row.get_ref(0)?.as_str()?;
                if !quip_agents.contains(agent) && agents.iter().any(|a| a == agent) {
                    let last = row.get::<_, i64>(1)?;
                    page["claim_after_seconds"][agent] =
                        json!(MIN_INTERVAL - self.timestamp.saturating_sub(last).max(0));
                }
            }
        }
        if include_submitted_replies {
            page["submitted_replies"] = json!(submitted_replies);
        }
        Ok(page)
    }
    pub(super) fn wake_check(
        &self,
        who: &Agent,
        message_id: &str,
        attempt_id: &str,
        target_id: &WakeTarget,
    ) -> Result<Value> {
        id(attempt_id)?;
        target(target_id)?;
        let record = self.wake_record(message_id)?.context(UNAVAILABLE)?;
        ensure!(record.agent == who.id, UNAVAILABLE);
        ensure!(
            record.attempt_id == attempt_id && &record.target == target_id,
            "wake dispatch does not match this attempt and host conversation"
        );
        let message = self.message(message_id)?;
        let eligible = self.wake_eligible(&record, &message)?;
        Ok(json!({"record":record,"eligible":eligible}))
    }

    fn wake_eligible(&self, record: &WakeRecord, message: &Message) -> Result<bool> {
        if record.state != WakeState::Uncertain
            || message.recipient != record.agent
            || message.acknowledged
            || !self.deliverable(message)?
        {
            return Ok(false);
        }
        if matches!(record.target, WakeTarget::Quip { .. }) {
            return Ok(record.inbox_seen_at.is_none()
                && !self
                    .db
                    .prepare_cached(
                        "SELECT 1 FROM restore_fenced_wakes WHERE message=?1
                     UNION ALL SELECT 1 FROM work_entries WHERE message_id=?1",
                    )?
                    .exists([&message.id])?
                && self.claimed_relay_visible(message)?);
        }
        self.relay_inbox_visible(message)
    }

    fn wake_record(&self, message_id: &str) -> Result<Option<WakeRecord>> {
        record(self.db, message_id)
    }

    fn wake_write(&self, record: &WakeRecord) -> Result<()> {
        let payload = serde_json::to_string(record)?;
        ensure!(payload.len() <= RECORD_BYTES, "wake record too large");
        ensure!(self.db.execute("UPDATE wake_dispatches SET payload=?1 WHERE message_id=?2 AND agent=?3 AND attempt_id=?4",
            params![payload,record.message_id,record.agent,record.attempt_id])? == 1, "wake record changed");
        Ok(())
    }

    pub(super) fn wake_pending(&self, who: &Agent) -> Result<Value> {
        let mut statement = self.db.prepare(
            "SELECT m.payload FROM messages m
            WHERE m.recipient=?1 AND m.acknowledged=0
            AND NOT EXISTS(SELECT 1 FROM restore_uncertain_messages WHERE message=m.id)
            AND NOT EXISTS(SELECT 1 FROM wake_dispatches w WHERE w.message_id=m.id)
            AND NOT EXISTS(SELECT 1 FROM direct_file_quiet_checkins q WHERE q.notice_id=m.id AND q.quiet_at<=?2)
            ORDER BY m.rowid",
        )?;
        let rows =
            statement.query_map(params![who.id, self.timestamp], |r| r.get::<_, String>(0))?;
        let mut pending = Vec::new();
        for row in rows {
            let message: Message = serde_json::from_str(&row?)?;
            if self.deliverable(&message)? && self.relay_inbox_visible(&message)? {
                let mut item = json!({"message_id":message.id,"expires_at":message.expires_at});
                if self.is_checkin(&message.id)? {
                    item["file_checkin_prompt_version"] =
                        json!(gent_protocol::wake::PromptFormat::FILE_CHECKIN_VERSION);
                }
                pending.push(item);
                if pending.len() == 50 {
                    break;
                }
            }
        }
        Ok(
            json!({"agent":who.id,"pending":pending,"limits":limits(),"explicit_reply_prompt":true,"reply_prompt_version":gent_protocol::wake::PromptFormat::VERSION}),
        )
    }

    pub(super) fn wake_claim(
        &self,
        who: &Agent,
        message_id: &str,
        attempt_id: &str,
        target_id: WakeTarget,
    ) -> Result<Value> {
        id(message_id)?;
        id(attempt_id)?;
        target(&target_id)?;
        if let Some(record) = self.wake_record(message_id)? {
            ensure!(record.agent == who.id, UNAVAILABLE);
            ensure!(
                record.attempt_id == attempt_id && record.target == target_id,
                "wake dispatch already claimed; inspect its outcome before any new submission"
            );
            return Ok(json!({"may_submit":false,"record":record}));
        }
        let message = self.message(message_id)?;
        ensure!(
            message.recipient == who.id
                && !message.acknowledged
                && !self.checkin_quiet(message_id)?
                && self.deliverable(&message)?
                && self.relay_inbox_visible(&message)?,
            UNAVAILABLE
        );
        let count: u64 = self
            .db
            .query_row("SELECT COUNT(*) FROM wake_dispatches", [], |r| r.get(0))?;
        ensure!(
            count < MAX_RECORDS,
            "wake journal is full; inspect gent wake status and gent wake clean; leave messages pending"
        );
        self.check_wake_budget(&who.id)?;
        let record = WakeRecord {
            direct: None,
            message_id: message_id.into(),
            agent: who.id.clone(),
            attempt_id: attempt_id.into(),
            target: target_id,
            state: WakeState::Uncertain,
            submission_id: None,
            inbox_seen_at: None,
            claimed_at: self.timestamp,
            updated_at: self.timestamp,
        };
        let payload = serde_json::to_string(&record)?;
        ensure!(payload.len() <= RECORD_BYTES, "wake record too large");
        self.db.execute("INSERT INTO wake_dispatches(message_id,agent,attempt_id,claimed_at,payload) VALUES(?1,?2,?3,?4,?5)",
            params![record.message_id,record.agent,record.attempt_id,record.claimed_at,payload])?;
        Ok(json!({"may_submit":true,"record":record}))
    }

    pub(super) fn wake_submitted(
        &self,
        who: &Agent,
        message_id: &str,
        attempt_id: &str,
        submission_id: &str,
    ) -> Result<Value> {
        id(attempt_id)?;
        id(submission_id)?;
        let mut record = self.wake_record(message_id)?.context(UNAVAILABLE)?;
        ensure!(record.agent == who.id, UNAVAILABLE);
        ensure!(
            record.attempt_id == attempt_id,
            "wake attempt does not match"
        );
        if let Some(existing) = &record.submission_id {
            ensure!(existing == submission_id, "wake submission does not match");
        } else {
            record.submission_id = Some(submission_id.into());
            record.state = WakeState::Submitted;
            record.updated_at = self.timestamp;
            self.wake_write(&record)?;
            self.note_quip_job_receipt(&record)?;
        }
        Ok(json!(record))
    }

    pub(super) fn wake_observe(&self, who: &Agent, message_id: &str) -> Result<()> {
        self.db.execute("UPDATE direct_file_checkin_messages SET seen=1 WHERE notice_id=?1 AND local_chat=?2 AND seen=0", params![message_id,who.id])?;
        if let Some(mut record) = self.wake_record(message_id)? {
            ensure!(
                record.agent == who.id,
                "wake record belongs to another chat"
            );
            if record.inbox_seen_at.is_none() {
                record.inbox_seen_at = Some(self.timestamp);
                record.updated_at = self.timestamp;
                self.wake_write(&record)?;
            }
        }
        Ok(())
    }

    pub(super) fn wake_show(&self, message_id: &str) -> Result<Value> {
        Ok(json!(
            self.wake_record(message_id)?
                .context("wake dispatch is not recorded")?
        ))
    }

    pub(super) fn inbox_delivery(&self, agent: &str) -> Result<Value> {
        let (waiting, submitted, uncertain): (u64, u64, u64) = self.db.query_row(
            "SELECT COUNT(CASE WHEN u.message IS NULL AND w.message_id IS NULL THEN 1 END),
                COUNT(CASE WHEN u.message IS NULL AND json_extract(w.payload,'$.state')='submitted'
                    AND json_extract(w.payload,'$.inbox_seen_at') IS NULL THEN 1 END),
                COUNT(CASE WHEN u.message IS NOT NULL OR json_extract(w.payload,'$.state')='uncertain' THEN 1 END)
             FROM messages m LEFT JOIN wake_dispatches w ON w.message_id=m.id
             LEFT JOIN restore_uncertain_messages u ON u.message=m.id
             WHERE m.recipient=?1 AND m.acknowledged=0 AND json_extract(m.payload,'$.expires_at')>?2",
            params![agent, self.timestamp], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let latest: Option<String> = self.db.query_row(
            "SELECT message_id FROM wake_dispatches WHERE agent=?1 ORDER BY claimed_at DESC,rowid DESC LIMIT 1",
            [agent], |r| r.get(0)).optional()?;
        let latest = latest
            .map(|id| {
                let record = self
                    .wake_record(&id)?
                    .context("wake dispatch disappeared")?;
                let status = delivery_status(&record);
                let mut value = json!(record);
                value["delivery_status"] = json!(status);
                Ok::<_, anyhow::Error>(value)
            })
            .transpose()?;
        Ok(
            json!({"waiting_for_host":waiting,"submitted_not_seen":submitted,
            "uncertain":uncertain,"latest":latest,
            "scope":"Dispatch evidence, not live host availability. Submission does not prove the chat has seen or acted on the message."}),
        )
    }

    pub(super) fn wake_list(&self, after: Option<&str>) -> Result<Value> {
        if let Some(after) = after {
            id(after)?;
        }
        let mut statement = self.db.prepare("SELECT message_id FROM wake_dispatches WHERE message_id>?1 ORDER BY message_id LIMIT 51")?;
        let ids = statement
            .query_map([after.unwrap_or("")], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let entries = ids
            .iter()
            .take(50)
            .map(|id| self.wake_show(id))
            .collect::<Result<Vec<_>>>()?;
        Ok(
            json!({"entries":entries,"has_more":ids.len()>50,"next_after":ids.iter().take(50).next_back(),"limits":limits()}),
        )
    }
}

fn delivery_status(record: &WakeRecord) -> &'static str {
    if record.inbox_seen_at.is_some() {
        "seen"
    } else if record.state == WakeState::Submitted {
        "submitted_not_seen"
    } else {
        "submission_uncertain"
    }
}
