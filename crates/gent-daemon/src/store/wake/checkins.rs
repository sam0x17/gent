//! Materialize committed transfer events as ordinary, local, one-way messages.
//! The original file grant remains an additional condition on every disclosure.
use super::*;
mod notice;
use notice::Notice;

const BATCH: usize = 32;
const RETRY_SECONDS: i64 = 60;

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS direct_file_checkin_messages(
            notice_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
            event_id INTEGER NOT NULL UNIQUE, transfer_id TEXT NOT NULL, local_chat TEXT NOT NULL,
            direction TEXT NOT NULL, created_at INTEGER NOT NULL, progress INTEGER NOT NULL,
            heartbeat INTEGER NOT NULL, seen INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS direct_file_checkin_messages_transfer
             ON direct_file_checkin_messages(transfer_id,event_id);
         CREATE TABLE IF NOT EXISTS direct_file_checkin_retries(
            transfer_id TEXT PRIMARY KEY REFERENCES direct_file_transfers(message_id) ON DELETE CASCADE,
            retry_at INTEGER NOT NULL);
         CREATE VIEW IF NOT EXISTS direct_file_quiet_checkins AS
            SELECT n.notice_id,CASE WHEN n.seen OR n.heartbeat THEN 0 ELSE n.created_at+300 END quiet_at
            FROM direct_file_checkin_messages n WHERE n.seen OR (n.progress AND EXISTS(
                SELECT 1 FROM direct_file_checkin_messages later
                WHERE later.transfer_id=n.transfer_id AND later.event_id>n.event_id));",
    )?;
    Ok(())
}

impl StoreSession<'_> {
    pub(in crate::store) fn is_checkin(&self, message_id: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT 1 FROM direct_file_checkin_messages WHERE notice_id=?1")?
            .exists([message_id])?)
    }

    pub(in crate::store) fn checkin_deliverable(&self, message: &Message) -> Result<bool> {
        // This binding outlives the transfer row if normal history retention
        // removes it first. A missing original grant then fails closed.
        let binding = self.db.prepare_cached(
            "SELECT transfer_id,local_chat,direction FROM direct_file_checkin_messages WHERE notice_id=?1",
        )?.query_row([&message.id], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?;
        match binding {
            None => Ok(true),
            Some((transfer, chat, direction)) => Ok(message.recipient == chat
                && self.direct_file_checkin_allowed(&transfer, &chat, &direction)?),
        }
    }

    pub(super) fn checkin_quiet(&self, message_id: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT 1 FROM direct_file_quiet_checkins WHERE notice_id=?1 AND quiet_at<=?2",
            )?
            .exists(params![message_id, self.timestamp])?)
    }

    // A slow host needs the latest periodic snapshot. Replace only a heartbeat
    // that has never been claimed, seen, acknowledged, or used for work.
    fn replace_waiting_heartbeat(&self, notice: &Notice, text: &str) -> Result<bool> {
        let waiting = self
            .db
            .prepare_cached(
                "SELECT n.notice_id,json_extract(m.payload,'$.text'),
                 EXISTS(SELECT 1 FROM wake_dispatches w WHERE w.message_id=n.notice_id)
                 OR EXISTS(SELECT 1 FROM work_entries w WHERE w.message_id=n.notice_id)
             FROM direct_file_checkin_messages n JOIN messages m ON m.id=n.notice_id
             WHERE n.transfer_id=?1 AND n.heartbeat AND n.seen=0 AND m.acknowledged=0
             AND json_extract(m.payload,'$.expires_at')>?2 AND NOT EXISTS(
                 SELECT 1 FROM direct_file_checkin_messages later
                 WHERE later.transfer_id=n.transfer_id AND later.event_id>n.event_id)",
            )?
            .query_row(params![notice.transfer, self.timestamp], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            })
            .optional()?;
        let Some((id, previous, claimed)) = waiting else {
            return Ok(true);
        };
        if previous == text {
            return Ok(false);
        }
        if !claimed {
            // Notices open private, local, reply-disabled exchanges. Both
            // deletes and the replacement send share the event savepoint.
            self.db.execute("DELETE FROM messages WHERE id=?1", [&id])?;
            self.db
                .execute("DELETE FROM exchanges WHERE id=?1", [&id])?;
        }
        Ok(true)
    }

    // Return true to consume this exact event, false to withhold it for retry.
    fn materialize_checkin(&mut self, notice: &Notice) -> Result<bool> {
        if notice.created.saturating_add(EXCHANGE_TTL_SECONDS) <= self.timestamp
            || !self.direct_file_checkin_allowed(
                &notice.transfer,
                &notice.chat,
                &notice.direction,
            )?
        {
            return Ok(true);
        }
        let recipient = self.get_agent(&notice.chat)?;
        let sender =
            self.service_agent("direct_file_checkin_credential", "Gent Files", "gent-files")?;
        if !self.config.policy.can_open(&sender, &recipient) {
            // Commit registration so its ID can be granted the same
            // permissions as any other local sender.
            return Ok(false);
        }
        let text = notice.text()?;
        if notice.heartbeat && !self.replace_waiting_heartbeat(notice, &text)? {
            return Ok(true);
        }
        let request_id = uuid::Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            self.timestamp.try_into()?,
            0,
        ))
        .to_string();
        let sent = self.send(
            &sender,
            &notice.chat,
            &request_id,
            text,
            vec![],
            SendContext::default(),
        )?;
        let id = sent["message_id"]
            .as_str()
            .context("missing file check-in message ID")?;
        self.db.execute(
            "INSERT INTO direct_file_checkin_messages
            (notice_id,event_id,transfer_id,local_chat,direction,created_at,progress,heartbeat)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                id,
                notice.event,
                notice.transfer,
                notice.chat,
                notice.direction,
                notice.created,
                notice.progress,
                notice.heartbeat
            ],
        )?;
        Ok(true)
    }
}

impl Store {
    pub(crate) fn next_direct_file_delivery_at(&self) -> Result<Option<i64>> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT min(max(e.created_at,COALESCE(r.retry_at,0))) FROM direct_file_checkins e
             LEFT JOIN direct_file_checkin_retries r ON r.transfer_id=e.message_id",
            )?
            .query_row([], |r| r.get(0))?)
    }

    /// Caller obtains fresh local service admission before each bounded batch.
    pub(crate) fn deliver_direct_file_checkins(&mut self) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let timestamp = requests::clock(&tx, now())?;
        let state = self.identity.state(&tx)?;
        state.authorize_node(
            self.local_node_id(),
            &self.identity.node.public_key(),
            timestamp.try_into()?,
        )?;
        ensure!(
            state.may_exchange_data(self.local_node_id()),
            "node messaging is suspended"
        );
        let mut session = self.network_session(&tx, state);
        session.timestamp = timestamp;
        for _ in 0..BATCH {
            let Some(notice) = Notice::next(&tx, timestamp)? else {
                break;
            };
            tx.execute_batch("SAVEPOINT materialize_checkin")?;
            let consumed = match session.materialize_checkin(&notice) {
                Ok(consumed) => consumed,
                Err(error) => {
                    tx.execute_batch("ROLLBACK TO materialize_checkin")?;
                    eprintln!("Gent file check-in delivery deferred: {error}");
                    false
                }
            };
            tx.execute_batch("RELEASE materialize_checkin")?;
            if consumed {
                ensure!(
                    tx.execute(
                        "DELETE FROM direct_file_checkins WHERE event_id=?1",
                        [notice.event]
                    )? == 1,
                    "file check-in changed during delivery"
                );
                tx.execute(
                    "DELETE FROM direct_file_checkin_retries WHERE transfer_id=?1",
                    [&notice.transfer],
                )?;
            } else {
                tx.execute(
                    "INSERT INTO direct_file_checkin_retries(transfer_id,retry_at) VALUES(?1,?2)
                    ON CONFLICT(transfer_id) DO UPDATE SET retry_at=excluded.retry_at",
                    params![notice.transfer, timestamp.saturating_add(RETRY_SECONDS)],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
