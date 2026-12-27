//! Authenticated capability proofs select the highest mutually supported codec.
use super::*;

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS wire_peers(peer TEXT PRIMARY KEY,peer_key BLOB NOT NULL,version INTEGER NOT NULL,confirmed_at INTEGER NOT NULL);")?;
    Ok(())
}

pub(super) fn acknowledgement(challenge: uuid::Uuid, version: u8) -> uuid::Uuid {
    let digest = Sha256::digest(
        [
            b"gent/wire-capability/v1\0".as_slice(),
            challenge.as_bytes(),
            &[version],
        ]
        .concat(),
    );
    let mut bytes: [u8; 16] = digest[..16].try_into().unwrap();
    bytes[6] = (bytes[6] & 15) | 0x40;
    bytes[8] = (bytes[8] & 63) | 0x80;
    uuid::Uuid::from_bytes(bytes)
}

impl StoreSession<'_> {
    pub(super) fn wire_version(&self, peer: &str) -> Result<u8> {
        let Some(member) = self.state.state().nodes.get(peer) else {
            return Ok(1);
        };
        let version: Option<u8> = self.db.query_row("SELECT version FROM wire_peers WHERE peer=?1 AND peer_key=?2 AND confirmed_at>=?3 AND confirmed_at<=?4",params![peer,member.signing_key.as_slice(),self.timestamp-90,self.timestamp],|r|r.get(0)).optional()?;
        Ok(version
            .filter(|v| crate::messages::wire::NEGOTIATED.contains(v))
            .unwrap_or(1))
    }

    /// Display historical directory agreement after the live codec proof ages out.
    /// Queued records still use wire_version() and its freshness checks.
    pub(super) fn last_wire_version(
        &self,
        peer: &str,
        key: &gent_crypto::PublicKey,
    ) -> Result<Option<u8>> {
        Ok(self
            .db
            .query_row(
                "SELECT version FROM wire_peers WHERE peer=?1 AND peer_key=?2",
                params![peer, key.as_slice()],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(super) fn confirm_wire_version(&self, peer: &str, version: u8) -> Result<()> {
        ensure!(
            crate::messages::wire::NEGOTIATED.contains(&version),
            "unsupported wire capability"
        );
        // A new capability proof may arrive inside an older queued envelope.
        // Keep the stronger evidence until it expires. In particular, lower
        // records must not extend its freshness and prevent a later downgrade.
        if self.wire_version(peer)? > version {
            return Ok(());
        }
        let member = self.state.state().nodes.get(peer).context("unknown peer")?;
        let previous = self
            .last_wire_version(peer, &member.signing_key)?
            .unwrap_or_default();
        if previous < crate::messages::wire::CHAT_MOVE_CAPABILITY
            && version >= crate::messages::wire::CHAT_MOVE_CAPABILITY
        {
            // Retry pages where we previously omitted moved chats.
            self.db.execute(
                "UPDATE directory_push SET local_hash=NULL,cursor='',complete=0 WHERE peer=?1",
                [peer],
            )?;
        }
        let learned_activity = [
            crate::messages::wire::MESSAGE_DATES_VERSION,
            crate::messages::wire::CHAT_PROFILE_CAPABILITY,
            crate::messages::wire::CHAT_VOLUME_CAPABILITY,
            crate::messages::wire::CHAT_MOVE_CAPABILITY,
        ]
        .iter()
        .any(|&threshold| previous < threshold && version >= threshold);
        let confirmed = self.db.execute(
            "INSERT INTO wire_peers(peer,peer_key,version,confirmed_at)
             SELECT peer,peer_key,?3,?4 FROM network_links WHERE peer=?1 AND peer_key=?2
             ON CONFLICT(peer) DO UPDATE SET peer_key=excluded.peer_key,
                version=excluded.version,confirmed_at=excluded.confirmed_at",
            params![peer, member.signing_key.as_slice(), version, self.timestamp],
        )?;
        if confirmed == 1
            && version >= crate::messages::wire::DASHBOARD_VERSION
            && network::active_peer(&self.state, peer, &member.signing_key, self.timestamp).is_ok()
        {
            self.dashboard_sync(peer, &member.signing_key)?;
            if version >= crate::messages::wire::INBOX_CAPABILITY {
                self.human_sync_peer(peer)?;
            }
            // An idle publisher may learn of a reader's upgrade only from the
            // reader's incoming record. Send retained dates and profiles on that proof.
            if learned_activity {
                self.confirm_activity_support(peer)?;
            }
        }
        Ok(())
    }
}
