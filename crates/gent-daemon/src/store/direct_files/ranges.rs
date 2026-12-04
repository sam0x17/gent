use super::*;

#[derive(Debug)]
pub(crate) struct DirectFileUnavailable(pub &'static str);
impl std::fmt::Display for DirectFileUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for DirectFileUnavailable {}

#[derive(Clone, Debug)]
pub(crate) struct DirectFileJob {
    pub message_id: String,
    pub peer: String,
    pub offset: u64,
    pub size: u64,
    pub complete: bool,
    pub cancelled: bool,
}

pub(crate) struct SourceRange {
    home: PathBuf,
    agent: String,
    name: String,
    source: SourceStamp,
    offset: u64,
}
impl SourceRange {
    pub(crate) fn read(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        ensure!(
            offset == self.offset && offset <= self.source.bytes,
            "wrong direct file range"
        );
        transfer::read_source_range(
            &self.home,
            &self.agent,
            &self.name,
            &self.source,
            offset,
            len,
        )
        .map_err(|e| {
            if e.is::<transfer::SourceChanged>() {
                DirectFileUnavailable("source file changed or is unavailable").into()
            } else {
                e
            }
        })
    }
}

pub(crate) struct SinkRange {
    home: PathBuf,
    agent: String,
    id: String,
    receiver: ReceiverFile,
}
impl SinkRange {
    pub(crate) fn append(&self, bytes: &[u8]) -> Result<ReceiverFile> {
        transfer::append_range(&self.home, &self.agent, &self.id, &self.receiver, bytes)
    }
    pub(crate) fn verify_while(
        &self,
        keep_going: impl FnMut() -> bool,
    ) -> Result<VerifiedReceiver> {
        transfer::verify_receiver_while(
            &self.home,
            &self.agent,
            &self.id,
            &self.receiver,
            keep_going,
        )
    }
}

impl StoreSession<'_> {
    fn transfer_peer(&self, peer: &str, id: &str, sending: bool) -> Result<Row> {
        Row::load(self.db, id)?
            .filter(|row| {
                row.peer == peer
                    && (row.direction == "send") == sending
                    && row.local().node == self.identity.node.id()
            })
            .ok_or_else(|| DirectFileUnavailable("direct file offer unavailable").into())
    }

    fn file_range(&self, peer: &str, id: &str, offset: u64, sending: bool) -> Result<Row> {
        let row = self.transfer_peer(peer, id, sending)?;
        if self.timestamp >= row.deadline {
            return Err(DirectFileUnavailable("direct file transfer expired").into());
        }
        match row.state.as_str() {
            "cancelled" => {
                return Err(DirectFileUnavailable("direct file transfer cancelled").into());
            }
            "failed" => return Err(DirectFileUnavailable("direct file transfer failed").into()),
            "expired" => return Err(DirectFileUnavailable("direct file transfer expired").into()),
            "offered" if sending && offset == 0 => {
                // Once the receiver contacts this sender, this narrow grant survives
                // removal of the ordinary message. Every later range rechecks both keys.
                let b = self.direct_file_binding(&self.message(id)?)?;
                ensure!(
                    b.descriptor == row.binding.descriptor
                        && b.sender == row.binding.sender
                        && b.recipient == row.binding.recipient,
                    "direct file offer binding changed"
                );
            }
            "accepted" => {}
            _ => anyhow::bail!("direct file transfer is not active"),
        }
        self.check_file_grant(&row.binding)?;
        ensure!(
            offset <= row.binding.descriptor.bytes
                && (if sending {
                    offset <= row.served
                } else {
                    offset == row.offset
                }),
            "unexpected direct file offset"
        );
        Ok(row)
    }
}

impl Store {
    fn file_session<'a>(&'a self, db: &'a Connection) -> Result<StoreSession<'a>> {
        let mut session = self.network_session(db, self.identity.state(db)?);
        session.timestamp = requests::diagnostic_clock(db, now())?;
        Ok(session)
    }
    pub(crate) fn direct_file_jobs(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DirectFileJob>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT message_id,peer,transferred_bytes,size_bytes,state FROM direct_file_transfers
            WHERE direction='receive' AND message_id>?1 AND (state='accepted' OR pending_ack=1)
            AND deadline>?2 ORDER BY message_id LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![
                after.unwrap_or(""),
                requests::diagnostic_clock(&self.db, now())?,
                limit.min(256)
            ],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )?;
        rows.map(|r| {
            let (message_id, peer, offset, size, state) = r?;
            Ok(DirectFileJob {
                message_id,
                peer,
                offset: offset.parse()?,
                size: size.parse()?,
                complete: state == "complete",
                cancelled: state == "cancelled",
            })
        })
        .collect()
    }

    pub(crate) fn direct_file_source(
        &mut self,
        peer: &str,
        id: &str,
        offset: u64,
    ) -> Result<SourceRange> {
        let tx = self.db.unchecked_transaction()?;
        let s = self.file_session(&tx)?;
        let row = s.file_range(peer, id, offset, true)?;
        if row.state == "offered" {
            tx.execute(
                "UPDATE direct_file_transfers SET state='accepted',deadline=?2 WHERE message_id=?1",
                params![id, s.timestamp + IDLE_SECONDS],
            )?;
        }
        let source = serde_json::from_str(
            row.source
                .as_deref()
                .context("missing pinned direct file source")?,
        )?;
        checkins::commit(
            &self.file_checkin_wakeup,
            id,
            s.timestamp,
            row.state == "offered",
            tx,
        )?;
        Ok(SourceRange {
            home: self.home.clone(),
            agent: row.binding.sender.chat,
            name: row.binding.descriptor.name,
            source,
            offset,
        })
    }

    pub(crate) fn direct_file_served(
        &mut self,
        peer: &str,
        id: &str,
        offset: u64,
        len: usize,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let s = self.file_session(&tx)?;
        let row = s.file_range(peer, id, offset, true)?;
        let end = offset
            .checked_add(u64::try_from(len)?)
            .context("direct file range overflow")?;
        let size = row.binding.descriptor.bytes;
        ensure!(
            row.state == "accepted"
                && len <= transfer::MAX_RANGE
                && end <= size
                && (len > 0 || offset == size),
            "invalid served file range"
        );
        let eof = len == 0 && end == size;
        if end > row.served || offset > row.offset || (eof && !row.eof_checked) {
            tx.execute(
                "UPDATE direct_file_transfers SET served_bytes=?2,transferred_bytes=?3,
                eof_checked=?4,deadline=?5 WHERE message_id=?1",
                params![
                    id,
                    end.max(row.served).to_string(),
                    offset.max(row.offset).to_string(),
                    row.eof_checked || eof,
                    s.timestamp + IDLE_SECONDS
                ],
            )?;
        }
        // served_bytes reserves the range before QUIC writes it. Only the
        // receiver's next requested offset confirms bytes on the sender.
        checkins::commit(
            &self.file_checkin_wakeup,
            id,
            s.timestamp,
            offset > row.offset,
            tx,
        )
    }

    pub(crate) fn direct_file_sink(&self, peer: &str, id: &str, offset: u64) -> Result<SinkRange> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let s = self.file_session(&tx)?;
        let row = s.file_range(peer, id, offset, false)?;
        let agent = row.binding.recipient.chat;
        let receiver = if let Some(saved) = row.receiver {
            serde_json::from_str(&saved)?
        } else {
            // Install the empty inode under the store lock once. A cancelled worker
            // holding an older handle can never recreate a partial after cleanup.
            let d = &row.binding.descriptor;
            let created = transfer::create_receiver(
                &self.home,
                &agent,
                id,
                &d.name,
                d.bytes,
                row.reservation
                    .as_deref()
                    .context("missing receiver reservation")?,
            );
            let receiver = match created {
                Ok(file) => file,
                Err(error) if retryable_file_io(&error) => return Err(error),
                Err(error) => {
                    tx.execute("UPDATE direct_file_transfers SET state='failed',error=?2,cleanup=1,deadline=?3 WHERE message_id=?1",
                        params![id,format!("cannot prepare direct file destination: {error}").chars().take(256).collect::<String>(),s.timestamp+IDLE_SECONDS])?;
                    checkins::commit(&self.file_checkin_wakeup, id, s.timestamp, true, tx)?;
                    return Err(error);
                }
            };
            tx.execute(
                "UPDATE direct_file_transfers SET receiver=?2 WHERE message_id=?1",
                params![id, serde_json::to_string(&receiver)?],
            )?;
            receiver
        };
        tx.commit()?;
        Ok(SinkRange {
            home: self.home.clone(),
            agent,
            id: id.into(),
            receiver,
        })
    }

    pub(crate) fn direct_file_check(
        &self,
        peer: &str,
        id: &str,
        offset: u64,
        sending: bool,
    ) -> Result<()> {
        self.file_session(&self.db)?
            .file_range(peer, id, offset, sending)?;
        Ok(())
    }

    pub(crate) fn direct_file_advance(
        &mut self,
        peer: &str,
        id: &str,
        expected: u64,
        next: ReceiverFile,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let s = self.file_session(&tx)?;
        let row = s.file_range(peer, id, expected, false)?;
        ensure!(
            row.reservation.as_ref() == Some(&next.reservation)
                && next.offset > expected
                && next.offset - expected <= transfer::MAX_RANGE as u64
                && next.offset <= row.binding.descriptor.bytes,
            "invalid direct file checkpoint"
        );
        tx.execute("UPDATE direct_file_transfers SET transferred_bytes=?2,receiver=?3,deadline=?4 WHERE message_id=?1",
            params![id,next.offset.to_string(),serde_json::to_string(&next)?,s.timestamp+IDLE_SECONDS])?;
        checkins::commit(&self.file_checkin_wakeup, id, s.timestamp, true, tx)
    }

    pub(crate) fn direct_file_finish(
        &mut self,
        peer: &str,
        id: &str,
        offset: u64,
        verified: &VerifiedReceiver,
    ) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let s = self.file_session(&tx)?;
        let row = s.file_range(peer, id, offset, false)?;
        let checkpoint = &verified.checkpoint;
        ensure!(
            offset == row.binding.descriptor.bytes
                && checkpoint.offset == offset
                && row.reservation.as_ref() == Some(&checkpoint.reservation),
            "wrong final direct file checkpoint"
        );
        if let Some(receiver) = row.receiver {
            ensure!(
                &serde_json::from_str::<ReceiverFile>(&receiver)? == checkpoint,
                "receiver changed before publication"
            );
        } else {
            ensure!(offset == 0, "missing final receiver checkpoint");
        }
        let path = match transfer::finish_receiver(
            &self.home,
            &row.binding.recipient.chat,
            id,
            verified,
        ) {
            Ok(path) => path,
            Err(error) if error.is::<transfer::DestinationChanged>() => {
                tx.execute("UPDATE direct_file_transfers SET state='failed',error=?2,cleanup=1,deadline=?3 WHERE message_id=?1",
                    params![id,format!("cannot publish direct file: {error}").chars().take(256).collect::<String>(),s.timestamp+IDLE_SECONDS])?;
                checkins::commit(&self.file_checkin_wakeup, id, s.timestamp, true, tx)?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        tx.execute("UPDATE direct_file_transfers SET state='complete',path=?2,pending_ack=1,deadline=?3 WHERE message_id=?1",
            params![id,path.to_str().context("invalid export path")?,s.timestamp+IDLE_SECONDS])?;
        checkins::commit(&self.file_checkin_wakeup, id, s.timestamp, true, tx)
    }

    pub(crate) fn direct_file_ack(&mut self, peer: &str, id: &str, size: u64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let s = self.file_session(&tx)?;
        let row = s.transfer_peer(peer, id, true)?;
        ensure!(
            row.binding.descriptor.bytes == size && row.offset == size && row.eof_checked,
            "incorrect direct file completion receipt"
        );
        if row.state != "complete" {
            s.file_range(peer, id, size, true)?;
            tx.execute(
                "UPDATE direct_file_transfers SET state='complete',deadline=?2 WHERE message_id=?1",
                params![id, s.timestamp + IDLE_SECONDS],
            )?;
        }
        checkins::commit(
            &self.file_checkin_wakeup,
            id,
            s.timestamp,
            row.state != "complete",
            tx,
        )
    }

    pub(crate) fn direct_file_acked(&mut self, peer: &str, id: &str) -> Result<()> {
        self.db.execute(
            "UPDATE direct_file_transfers SET pending_ack=0 WHERE message_id=?1
            AND direction='receive' AND peer=?2 AND state IN ('complete','cancelled')",
            params![id, peer],
        )?;
        Ok(())
    }

    pub(crate) fn direct_file_peer_cancel(&mut self, peer: &str, id: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let s = self.file_session(&tx)?;
        let row = s.transfer_peer(peer, id, true)?;
        s.check_file_grant(&row.binding)?;
        let changed = tx.execute(
            "UPDATE direct_file_transfers SET state='cancelled',deadline=?2 WHERE message_id=?1
            AND state IN ('offered','accepted')",
            params![id, s.timestamp + IDLE_SECONDS],
        )?;
        checkins::commit(&self.file_checkin_wakeup, id, s.timestamp, changed != 0, tx)
    }

    pub(crate) fn direct_file_fail(
        &mut self,
        peer: &str,
        id: &str,
        sending: bool,
        reason: &str,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let timestamp = requests::diagnostic_clock(&tx, now())?;
        let changed = tx.execute("UPDATE direct_file_transfers SET state='failed',error=?4,cleanup=(direction='receive'),deadline=?5
            WHERE message_id=?1 AND peer=?2 AND direction=?3 AND state IN ('accepted','offered')",
            params![id,peer,if sending {"send"}else{"receive"},reason.chars().take(256).collect::<String>(),timestamp+IDLE_SECONDS])?;
        checkins::commit(&self.file_checkin_wakeup, id, timestamp, changed != 0, tx)
    }
}
