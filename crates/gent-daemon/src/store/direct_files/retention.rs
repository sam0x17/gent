use super::*;

impl Store {
    pub(in crate::store) fn clean_direct_files(&mut self) -> Result<()> {
        let timestamp = requests::diagnostic_clock(&self.db, now())?;
        self.db.execute(
            "UPDATE direct_file_transfers SET state='expired',deadline=?2,
            cleanup=(direction='receive') WHERE state IN ('accepted','offered') AND deadline<=?1",
            params![timestamp, timestamp + IDLE_SECONDS],
        )?;
        // Cleanup is retried independently of message retention. Never unlink a
        // published result, or an inode that no longer belongs to this transfer.
        let ids = self
            .db
            .prepare(
                "SELECT message_id FROM direct_file_transfers WHERE cleanup=1
            AND cleanup_after<=?1 ORDER BY cleanup_after,message_id LIMIT 8",
            )?
            .query_map([timestamp], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            let row = Row::load(&self.db, &id)?.context("missing direct file cleanup record")?;
            let b = &row.binding;
            let result = if let Some(receiver) = row.receiver {
                transfer::cancel_receiver(
                    &self.home,
                    &b.recipient.chat,
                    &id,
                    &serde_json::from_str(&receiver)?,
                )
            } else {
                transfer::cancel_reservation(
                    &self.home,
                    &b.recipient.chat,
                    &id,
                    &b.descriptor.name,
                    b.descriptor.bytes,
                    row.reservation
                        .as_deref()
                        .context("missing file reservation")?,
                )
            };
            match result {
                Ok(()) => {
                    self.db.execute(
                        "UPDATE direct_file_transfers SET cleanup=0 WHERE message_id=?1",
                        [id],
                    )?;
                }
                Err(e) => {
                    self.db.execute("UPDATE direct_file_transfers SET cleanup_after=?2,error=?3 WHERE message_id=?1",
                    params![id,timestamp+300,format!("partial file cleanup: {e}").chars().take(256).collect::<String>()])?;
                }
            }
        }
        self.db.execute(
            "DELETE FROM direct_file_transfers WHERE deadline<=?1 AND cleanup=0
            AND state IN ('complete','failed','cancelled','expired')",
            [timestamp],
        )?;
        Ok(())
    }
}
