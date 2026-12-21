//! Evidence of a restored native link. An incident belongs to one pinned pair
//! of groups; a subsequent link to the same peer has a different identity.
use super::*;
use gent_crypto::{Digest, PublicKey, stream::Receipt};

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS data_link_incidents(
            peer TEXT NOT NULL, peer_key BLOB NOT NULL, outgoing BLOB NOT NULL, incoming BLOB NOT NULL,
            local_writer INTEGER NOT NULL, local_head INTEGER NOT NULL, local_digest BLOB NOT NULL,
            receipt BLOB NOT NULL, detected_at INTEGER NOT NULL,
            PRIMARY KEY(peer,peer_key,outgoing,incoming));
         CREATE VIEW IF NOT EXISTS current_data_link_incidents AS
            SELECT i.* FROM network_links l JOIN data_link_incidents i USING(peer,peer_key,outgoing,incoming);",
    )?;
    Ok(())
}

#[derive(Debug)]
pub struct DataLinkRollback {
    pub peer: String,
    pub peer_key: PublicKey,
    pub outgoing: Vec<u8>,
    pub incoming: Vec<u8>,
    pub local_writer: bool,
    pub local_head: u64,
    pub local_digest: Digest,
    pub receipt: Receipt,
    pub detected_at: i64,
}

impl Store {
    /// Wake the repair worker for tentative probes as well as fenced links.
    pub(crate) fn has_data_link_rollback(&self) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT 1 FROM link_repair_work WHERE expires IS NULL OR expires>?1 LIMIT 1",
            )?
            .exists([now()])?)
    }

    /// Return the first witness for the currently mapped native link. Recovery
    /// must recheck current membership and the group pair before activation.
    pub fn data_link_rollback(&self, peer: &str) -> Result<Option<DataLinkRollback>> {
        let mut query = self.db.prepare_cached(
            "SELECT peer_key,outgoing,incoming,local_writer,local_head,local_digest,receipt,detected_at
             FROM current_data_link_incidents WHERE peer=?1",
        )?;
        let mut rows = query.query([peer])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let peer_key: PublicKey = row.get(0)?;
        let state = self.identity.state(&self.db)?;
        let native_key = |id: &str| {
            state
                .state()
                .nodes
                .get(id)
                .filter(|member| member.hosted_by.is_none())
                .map(|member| member.signing_key)
        };
        if native_key(peer) != Some(peer_key)
            || native_key(self.local_node_id()) != Some(self.identity.node.public_key())
        {
            return Ok(None);
        }
        Ok(Some(DataLinkRollback {
            peer: peer.into(),
            peer_key,
            outgoing: row.get(1)?,
            incoming: row.get(2)?,
            local_writer: row.get(3)?,
            local_head: row.get(4)?,
            local_digest: row.get(5)?,
            receipt: Receipt::decode(row.get_ref(6)?.as_blob()?)?,
            detected_at: row.get(7)?,
        }))
    }

    /// The ordering layer has already authenticated the bound stream's writer,
    /// purpose and two-member roster. Pin both directions and the witnessed
    /// local head again in the same transaction that fences this link.
    pub(super) fn record_data_link_rollback(
        &self,
        peer: &str,
        local_writer: bool,
        local_head: u64,
        local_digest: Digest,
        receipt: &Receipt,
    ) -> Result<()> {
        ensure!(
            receipt.sequence() > local_head,
            "rollback requires an ahead receipt"
        );
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let changed =
            self.fence_data_link(&tx, peer, local_writer, local_head, local_digest, receipt)?;
        tx.commit()?;
        if changed {
            self.sync_health.link_repair.notify_one();
            self.sync_wakeup.notify_one();
        }
        Ok(())
    }

    /// An in-tail conflict may only reach this step with the authenticated
    /// challenge, in the transaction that persists its echo.
    pub(super) fn fence_data_link(
        &self,
        tx: &rusqlite::Transaction<'_>,
        peer: &str,
        local_writer: bool,
        local_head: u64,
        local_digest: Digest,
        receipt: &Receipt,
    ) -> Result<bool> {
        let timestamp = now();
        let state = self.identity.state(tx)?;
        let me = self.identity.node.id();
        let local_key = self.identity.node.public_key();
        network::active_peer(&state, me, &local_key, timestamp)?;
        let (key, outgoing, incoming): (PublicKey, Vec<u8>, Vec<u8>) = tx.query_row(
            "SELECT peer_key,outgoing,incoming FROM network_links WHERE peer=?1",
            [peer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        network::active_peer(&state, peer, &key, timestamp)?;
        let (group, writer, writer_key, reader_key) = if local_writer {
            (&outgoing, me, local_key, key)
        } else {
            (&incoming, peer, key, local_key)
        };
        ensure!(
            peer != me
                && receipt.group() == group
                && (local_writer || receipt.sequence() > local_head),
            "invalid rollback proof scope"
        );
        receipt.verify(&reader_key)?;
        // A concurrent replacement or legitimate advance invalidates the observation.
        let changed = tx.execute(
            "INSERT INTO data_link_incidents(peer,peer_key,outgoing,incoming,local_writer,local_head,local_digest,receipt,detected_at)
             SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9 FROM streams
             WHERE group_id=?10 AND purpose='data' AND writer=?11 AND writer_key=?12 AND head=?6 AND head_hash=?7
             ON CONFLICT(peer,peer_key,outgoing,incoming) DO NOTHING",
            params![peer,key,outgoing,incoming,local_writer,local_head,local_digest,receipt.encode()?,timestamp,group,writer,writer_key],
        )?;
        if changed != 0 {
            // A restored database can contain the previous pair's backoff.
            // Only a newly authenticated incident may reset it.
            tx.execute("DELETE FROM link_repair_schedule WHERE peer=?1", [peer])?;
            tx.execute("DELETE FROM link_repair_probes WHERE peer=?1", [peer])?;
            network::restore::fence(tx, &state, me, peer, &outgoing, &incoming, true)?;
        }
        Ok(changed != 0)
    }

    pub(crate) fn check_historical_reader_receipt(
        &self,
        group: &[u8],
        remote: &Receipt,
    ) -> Result<()> {
        let peer = self.data_peer(&self.db, group, false)?;
        ensure!(
            remote.group() == group,
            "checkpoint belongs to another stream"
        );
        // This signs the actual committed local head under the regular purpose,
        // writer, roster and membership checks. Compare against that head on
        // receipt of the response: direct transport can advance during the GET.
        let current = self.transport_receipt(group, false)?;
        if remote.sequence() > current.sequence() {
            self.record_data_link_rollback(
                &peer,
                false,
                current.sequence(),
                current.digest(),
                remote,
            )?;
            anyhow::bail!("historical receiver receipt is ahead of local stream");
        }
        Ok(())
    }
}
