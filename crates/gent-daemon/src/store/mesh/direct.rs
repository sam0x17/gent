//! Durable direct bootstrap mailboxes. These contain encrypted MLS setup only;
//! ordinary agent messages continue over their existing MLS links.
use super::*;
use gent_crypto::{peer::direct as crypto, stream::Receipt};

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS mesh_direct_outbox(id BLOB PRIMARY KEY,peer TEXT NOT NULL,fingerprint BLOB NOT NULL,packet BLOB,last_attempt INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS mesh_direct_inbox(id BLOB PRIMARY KEY,receipt BLOB NOT NULL,published INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS mesh_direct_probes(id BLOB PRIMARY KEY,last_attempt INTEGER NOT NULL);")?;
    Ok(())
}

fn current_outgoing_group(
    db: &Connection,
    state: &VerifiedState,
    me: &str,
    peer: &str,
    group: &[u8],
) -> Result<bool> {
    let link = signal_link(db, state, me, peer)?;
    Ok([b"offer".as_slice(), b"welcome"]
        .into_iter()
        .any(|step| signal_id(link, me, peer, step).as_bytes() == group))
}

impl StoreSession<'_> {
    pub(super) fn queue_direct_mesh(&self, envelope: MeshEnvelope) -> Result<()> {
        ensure!(
            envelope.origin == self.identity.node.id() && envelope.current(self.db, &self.state)?,
            "invalid local mesh origin"
        );
        envelope.validate_size()?;
        let id = envelope.id();
        let bytes = serde_json::to_vec(&envelope)?;
        let fingerprint: [u8; 32] = Sha256::digest(&bytes).into();
        if let Some(saved) = self
            .db
            .query_row(
                "SELECT fingerprint FROM mesh_direct_outbox WHERE id=?1",
                [id.as_bytes().as_slice()],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()?
        {
            ensure!(saved == fingerprint, "direct mesh retry changed");
            return Ok(());
        }
        let (count, used): (usize, usize) = self.db.query_row(
            "SELECT COUNT(*),COALESCE(SUM(length(packet)),0) FROM mesh_direct_outbox",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let packet = crypto::seal(
            &self.identity.node,
            &envelope.target_key,
            id.as_bytes(),
            &bytes,
        )?
        .encode()?;
        ensure!(
            count < 65536 && used.saturating_add(packet.len()) <= 64 * 1024 * 1024,
            "direct mesh capacity reached"
        );
        self.db.execute(
            "INSERT INTO mesh_direct_outbox(id,peer,fingerprint,packet) VALUES(?1,?2,?3,?4)",
            params![
                id.as_bytes().as_slice(),
                envelope.target,
                fingerprint.as_slice(),
                packet
            ],
        )?;
        Ok(())
    }
}

impl Store {
    pub(super) fn direct_mesh_offer_known(
        &self,
        state: &VerifiedState,
        peer: &str,
    ) -> Result<bool> {
        let me = self.local_node_id();
        let link = signal_link(&self.db, state, me, peer)?;
        let offer = signal_id(link, me, peer, b"offer");
        let (current, earlier, linked): (bool, bool, bool) = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM mesh_direct_outbox WHERE id=?1),
                    EXISTS(SELECT 1 FROM mesh_direct_outbox WHERE peer=?2),
                    EXISTS(SELECT 1 FROM network_links WHERE peer=?2)",
            params![offer.as_bytes().as_slice(), peer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        // Pre-migration pairing links have no direct handshake. A link installed
        // on this side alone can still owe the other peer a fresh Welcome.
        Ok(current
            || (linked
                && !cutover::pending(&self.db, peer)?
                && (!earlier || self.mesh_link_confirmed(peer)?)))
    }

    pub(crate) fn direct_mesh_outgoing(&self) -> Result<Vec<Packet>> {
        let state = self.identity.state(&self.db)?;
        if !state.may_exchange_data(self.local_node_id())
            || state.require_fresh(now() as u64).is_err()
        {
            return Ok(vec![]);
        }
        let rows = self.db.prepare("SELECT id,peer,packet FROM mesh_direct_outbox WHERE packet IS NOT NULL ORDER BY last_attempt,rowid LIMIT 8")?
            .query_map([], |r| Ok((r.get::<_,Vec<u8>>(0)?,r.get::<_,String>(1)?,r.get::<_,Vec<u8>>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut packets = Vec::new();
        for (id, peer, bytes) in rows {
            if state.state().nodes.contains_key(&peer) && !state.may_exchange_data(&peer) {
                self.db.execute(
                    "UPDATE mesh_direct_outbox SET last_attempt=?1 WHERE id=?2",
                    params![now(), id],
                )?;
                continue;
            }
            let scope = cutover::scope(&self.db, &state, self.local_node_id(), &peer)?;
            if scope.direct(&state)
                && state.transport_host(&peer).is_ok_and(|host| host == peer)
                && current_outgoing_group(&self.db, &state, self.local_node_id(), &peer, &id)?
                && !self.mesh_link_confirmed(&peer)?
            {
                packets.push(Packet::decode(&bytes)?);
            } else {
                self.db.execute(
                    "UPDATE mesh_direct_outbox SET packet=NULL WHERE id=?1",
                    [&id],
                )?;
            }
            self.db.execute(
                "UPDATE mesh_direct_outbox SET last_attempt=?1 WHERE id=?2",
                params![now(), id],
            )?;
        }
        Ok(packets)
    }

    pub(in crate::store) fn mesh_link_confirmed(&self, peer: &str) -> Result<bool> {
        // Enrollment and mesh setup can race. An installed local link alone
        // cannot cancel a Welcome the remote node still needs. A verified
        // receipt for application-stream traffic proves the peer has that link.
        let group: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT outgoing FROM network_links WHERE peer=?1
                 AND NOT EXISTS (SELECT 1 FROM current_data_link_incidents WHERE peer=?1)
                 AND NOT EXISTS (SELECT 1 FROM pending_mesh_repairs WHERE peer=?1)",
                [peer],
                |r| r.get(0),
            )
            .optional()?;
        let Some(group) = group else {
            return Ok(false);
        };
        Ok(self
            .transport_confirm(&group, false, None)?
            .is_some_and(|r| r.sequence() > 0))
    }

    pub(crate) fn direct_mesh_confirm(&self, receipt: &Receipt) -> Result<()> {
        let (peer, bytes): (String, Option<Vec<u8>>) = self.db.query_row(
            "SELECT peer,packet FROM mesh_direct_outbox WHERE id=?1",
            [receipt.group()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let state = self.identity.state(&self.db)?;
        let member = state
            .state()
            .nodes
            .get(&peer)
            .context("mesh peer no longer enrolled")?;
        ensure!(
            current_outgoing_group(
                &self.db,
                &state,
                self.local_node_id(),
                &peer,
                receipt.group()
            )?,
            "obsolete mesh receipt"
        );
        receipt.verify(&member.signing_key)?;
        if let Some(bytes) = bytes {
            let packet = Packet::decode(&bytes)?;
            ensure!(
                receipt.sequence() == 0 && receipt.digest() == packet.digest()?,
                "direct mesh receipt mismatch"
            );
        }
        Ok(())
    }

    pub(crate) fn direct_mesh_finished(&self, receipt: &Receipt) -> Result<()> {
        self.direct_mesh_confirm(receipt)?;
        self.db.execute(
            "UPDATE mesh_direct_outbox SET packet=NULL WHERE id=?1",
            [receipt.group()],
        )?;
        Ok(())
    }

    pub(crate) fn direct_mesh_incoming(&self) -> Result<Vec<(String, Vec<u8>)>> {
        let state = self.identity.state(&self.db)?;
        if !state.may_exchange_data(self.local_node_id())
            || state.require_fresh(now() as u64).is_err()
        {
            return Ok(vec![]);
        }
        let mut groups = Vec::new();
        for origin in state.state().nodes.keys().filter(|p| {
            *p != self.identity.node.id()
                && state.may_exchange_data(p)
                && state.transport_host(p).is_ok_and(|host| host == p.as_str())
        }) {
            let scope = cutover::scope(&self.db, &state, self.local_node_id(), origin)?;
            if !scope.direct(&state) {
                continue;
            }
            let me = self.local_node_id();
            let link = signal_link(&self.db, &state, origin, me)?;
            let linked: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM network_links WHERE peer=?1)",
                [origin],
                |r| r.get(0),
            )?;
            let offer = signal_id(link, me, origin, b"offer");
            let continuing = linked
                && self
                    .db
                    .prepare_cached("SELECT 1 FROM mesh_direct_outbox WHERE id=?1")?
                    .exists([offer.as_bytes().as_slice()])?
                && !self.mesh_link_confirmed(origin)?;
            for step in [b"offer".as_slice(), b"welcome".as_slice()] {
                let id = signal_id(link, origin, me, step);
                let last: Option<i64> = self
                    .db
                    .query_row(
                        "SELECT last_attempt FROM mesh_direct_probes WHERE id=?1",
                        [id.as_bytes().as_slice()],
                        |r| r.get(0),
                    )
                    .optional()?;
                // Once both sides have links, retained receipts still answer any
                // sender retry. Established pre-migration links need no probes.
                let published: Option<bool> = self
                    .db
                    .query_row(
                        "SELECT published FROM mesh_direct_inbox WHERE id=?1",
                        [id.as_bytes().as_slice()],
                        |r| r.get(0),
                    )
                    .optional()?;
                if published == Some(false)
                    || (published.is_none()
                        && (!linked || continuing || cutover::pending(&self.db, origin)?))
                {
                    groups.push((last.unwrap_or(0), origin.clone(), id.as_bytes().to_vec()));
                }
            }
        }
        groups.sort();
        let mut selected = Vec::new();
        for (_, peer, id) in groups.into_iter().take(8) {
            self.db.execute("INSERT INTO mesh_direct_probes VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET last_attempt=excluded.last_attempt", params![id,now()])?;
            selected.push((peer, id));
        }
        Ok(selected)
    }

    pub(crate) fn direct_mesh_receipt(&self, group: &[u8]) -> Result<Option<Receipt>> {
        self.db
            .query_row(
                "SELECT receipt FROM mesh_direct_inbox WHERE id=?1",
                [group],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()?
            .map(|b| Receipt::decode(&b))
            .transpose()
    }

    pub(crate) fn direct_mesh_receipt_published(&self, group: &[u8]) -> Result<()> {
        self.db.execute(
            "UPDATE mesh_direct_inbox SET published=1 WHERE id=?1",
            [group],
        )?;
        Ok(())
    }

    pub(crate) fn receive_direct_mesh(&self, peer: &str, packet: &Packet) -> Result<Receipt> {
        let tx = self.db.unchecked_transaction()?;
        let state = self.identity.state(&tx)?;
        let member = state
            .state()
            .nodes
            .get(peer)
            .context("mesh peer unavailable")?;
        state.authorize_node(peer, &member.signing_key, now() as u64)?;
        ensure!(
            state.may_exchange_data(peer) && state.may_exchange_data(self.local_node_id()),
            "mesh participant is suspended"
        );
        let scope = cutover::scope(&tx, &state, self.local_node_id(), peer)?;
        ensure!(
            scope.direct(&state),
            "direct mesh has no agreed repair generation"
        );
        let body = crypto::open(&self.identity.node, &member.signing_key, packet)?;
        let envelope: MeshEnvelope = serde_json::from_slice(&body)?;
        envelope.validate_size()?;
        ensure!(
            envelope.origin == peer
                && envelope.target == self.identity.node.id()
                && envelope.current(&tx, &state)?
                && envelope.id().as_bytes() == packet.group(),
            "direct mesh scope mismatch"
        );
        if let MeshSignal::Welcome { packet } = &envelope.signal
            && matches!(scope, cutover::Scope::Selected(_))
        {
            let setup = cutover::setup_link(&tx, &state, self.local_node_id(), peer)?;
            cutover::verify_welcome(
                &tx,
                setup,
                self.local_node_id(),
                &Packet::decode(&STANDARD.decode(packet)?)?,
            )?;
        }
        storage::admit(&tx, &envelope)?;
        let receipt =
            self.identity
                .node
                .sign_stream_receipt(packet.group(), 0, packet.digest()?)?;
        if let Some(previous) = self.direct_mesh_receipt(packet.group())? {
            ensure!(previous == receipt, "direct mesh history fork");
        }
        tx.execute(
            "INSERT INTO mesh_direct_inbox(id,receipt) VALUES(?1,?2) ON CONFLICT DO NOTHING",
            params![packet.group(), receipt.encode()?],
        )?;
        tx.commit()?;
        self.sync_wakeup.notify_one();
        Ok(receipt)
    }
}
