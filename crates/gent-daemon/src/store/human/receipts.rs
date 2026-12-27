//! A signed Sent card proves submission only. Project the collector's evidence
//! separately so a late receipt never moves the card, reopens input, overrides
//! manual handling or restores deleted content.
use super::*;
use gent_protocol::secret_handoff::EntryState;

fn receipt_id(entry: &Entry) -> String {
    gent_crypto::scoped_id(
        b"gent/inbox-secret-receipt/v1\0",
        &[entry.fingerprint.as_bytes()],
    )
    .to_string()
}

// Isolate ordinary markers and each issuer. Even a delayed negative receipt
// cannot obscure an acknowledgment for the same signed transfer.
pub(super) fn key(collector: &str, id: &str, acknowledged: bool) -> String {
    format!("secret-receipt/{collector}/{id}/{acknowledged}")
}

impl StoreSession<'_> {
    pub(super) fn secret_receipt(&self, entry: &Entry, collector: &str) -> Result<Option<bool>> {
        let id = receipt_id(entry);
        for acknowledged in [true, false] {
            if let Some(Doc::Received {
                receipt: Some(proof),
                ..
            }) = self.human_doc(&key(collector, &id, acknowledged))?
                && proof.collector == collector
                && proof.acknowledged == acknowledged
                && proof.verify(&id, &self.state).is_ok()
            {
                return Ok(Some(acknowledged));
            }
        }
        Ok(None)
    }

    // The ACK path also sees ordinary messages, the reverse readiness notice,
    // and files supplied by untrusted clients. None can certify a transfer.
    pub(in crate::store) fn record_secret_receipt(
        &self,
        m: &Message,
        acknowledged: bool,
    ) -> Result<()> {
        if !m.files.is_empty() && self.stage_secret_receipt(m, acknowledged)? {
            self.sync_human()?;
        }
        Ok(())
    }

    fn stage_secret_receipt(&self, m: &Message, acknowledged: bool) -> Result<bool> {
        let Ok(packet) = self.signed_transfer(m) else {
            return Ok(false);
        };
        let ready = packet.ready;
        let local = self.identity.node.id();
        if packet.armor.is_none()
            || ready.collector.node_id != local
            || ready.collector.chat_id != m.sender
            || ready.recipient.chat_id != m.recipient
            || !self.can_replicate(local)
            || crate::messages::message_id(&m.sender, &ready.request_id)
                .ok()
                .as_ref()
                != Some(&m.id)
        {
            return Ok(false);
        }
        let mid = secrets::entry_id(&m.sender, &ready.request_id)?;
        let Some(entry) = self.human_entry(&mid)? else {
            return Ok(false);
        };
        let Ok(card) = self.verify_card(&entry) else {
            return Ok(false);
        };
        if card.state != EntryState::Sent
            || card.ready != ready
            || self
                .secret_receipt(&entry, local)?
                .is_some_and(|ack| ack || !acknowledged)
        {
            return Ok(false);
        }
        let id = receipt_id(&entry);
        let receipt = self.identity.node.sign_secret_receipt(&id, acknowledged)?;
        Ok(self
            .replica_result(self.human_put(Doc::Received {
                id,
                receipt: Some(receipt),
            }))?
            .is_some())
    }

    pub(super) fn reconcile_secret_receipt(&self, mid: &str) -> Result<bool> {
        let Some(entry) = self.human_entry(mid)? else {
            return Ok(false);
        };
        let Ok(card) = self.verify_card(&entry) else {
            return Ok(false);
        };
        let local = self.identity.node.id();
        if card.state != EntryState::Sent
            || card.ready.collector.node_id != local
            || self.secret_receipt(&entry, local)? == Some(true)
        {
            return Ok(false);
        }
        let id = crate::messages::message_id(&entry.chat, &card.ready.request_id)?;
        let ack = self.db.query_row(
            "SELECT acknowledged FROM messages WHERE id=?1 AND sender=?2 AND recipient=?3 AND request_id=?4",
            params![id, entry.chat, card.ready.recipient.chat_id, card.ready.request_id],
            |r| r.get::<_, bool>(0),
        ).optional()?;
        if let Some(ack) = ack
            && (ack || self.message_rejected(&id)?)
        {
            return self.stage_secret_receipt(&self.message(&id)?, ack);
        }
        Ok(false)
    }
}

impl Store {
    // Reconcile retained submissions after an upgrade or rollback. Work newest
    // first in bounded transactions so a large Inbox cannot hold up sync.
    pub(in crate::store) fn backfill_secret_receipts(&mut self) -> Result<()> {
        let Some(before) = self.secret_receipts_before else {
            return Ok(());
        };
        let tx = self.db.unchecked_transaction()?;
        let session = self.network_session(&tx, self.identity.state(&tx)?);
        let local = self.identity.node.id();
        if !session.can_replicate(local) {
            return Ok(());
        }
        const BATCH: usize = 16;
        let rows = tx
            .prepare(
                "SELECT seq,substr(k,3) FROM human_items
             WHERE origin=?1 AND card IS NOT NULL AND deleted=0 AND seq<?2
             ORDER BY seq DESC LIMIT ?3",
            )?
            .query_map(params![local, before, BATCH], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut changed = false;
        for (_, id) in &rows {
            changed |= session.reconcile_secret_receipt(id)?;
        }
        if changed {
            session.sync_human()?;
        }
        tx.commit()?;
        self.secret_receipts_before = (rows.len() == BATCH).then(|| rows[BATCH - 1].0);
        if changed {
            self.sync_wakeup.notify_one();
        }
        Ok(())
    }
}
