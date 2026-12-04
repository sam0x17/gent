use super::*;
use gent_protocol::configuration_log::WriterCertificate;

pub(super) fn replace_certificate(
    db: &Connection,
    certificate: Option<&WriterCertificate>,
) -> Result<()> {
    db.execute("DELETE FROM peer_writer_certificate", [])?;
    if let Some(certificate) = certificate {
        db.execute(
            "INSERT INTO peer_writer_certificate VALUES(1,?1)",
            [serde_json::to_vec(certificate)?],
        )?;
    }
    Ok(())
}

impl Store {
    pub(super) fn accept_resume(&mut self, commit: &Commit, receipt: Receipt) -> Result<Receipt> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut state = self.identity.state(&tx)?;
        let bytes: Vec<u8> = tx.query_row(
            "SELECT head FROM peer_configuration WHERE singleton=1 AND active=1",
            [],
            |row| row.get(0),
        )?;
        let head = state.apply_resume_commit(commit, &serde_json::from_slice(&bytes)?)?;
        ensure!(
            receipt.head == head,
            "resume receipt differs from verified head"
        );
        encrypted::persist_authority(
            &tx,
            &self.identity.node,
            &state,
            std::slice::from_ref(state.signed()),
        )?;
        // A constrained resume has no key envelope and cannot rotate the write key.
        tx.execute(
            "UPDATE peer_configuration SET head=?1 WHERE singleton=1",
            [serde_json::to_vec(&head)?],
        )?;
        tx.execute(
            "INSERT INTO peer_configuration_history VALUES(?1,?2,?3)",
            params![
                head.sequence,
                serde_json::to_vec(&receipt)?,
                serde_json::to_vec(commit)?
            ],
        )?;
        decisions::accept(&tx, &state)?;
        tx.commit()?;
        let _ = self.project_config();
        self.sync_wakeup.notify_one();
        Ok(receipt)
    }
}
