use super::*;

pub(crate) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS data_link_repairs(
           peer TEXT PRIMARY KEY,peer_key BLOB NOT NULL,local_key BLOB NOT NULL,
           local_interval INTEGER NOT NULL,peer_interval INTEGER NOT NULL,
           old_outgoing BLOB NOT NULL,old_incoming BLOB NOT NULL,generation BLOB NOT NULL CHECK(length(generation)=16));
         CREATE TABLE IF NOT EXISTS link_repair_sessions(
           peer TEXT PRIMARY KEY,scope BLOB NOT NULL,seed BLOB NOT NULL,
           outbound BLOB,outbound_claim BLOB,echo BLOB,remote_base BLOB,until INTEGER NOT NULL DEFAULT 0,
           inbound_claim BLOB,token BLOB,expires INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS link_repair_ancestry(
           peer TEXT NOT NULL,scope BLOB NOT NULL,old_outgoing BLOB NOT NULL,old_incoming BLOB NOT NULL,
           successor_out BLOB,successor_in BLOB,PRIMARY KEY(peer,scope),UNIQUE(peer,successor_out,successor_in));
         CREATE TRIGGER IF NOT EXISTS link_repair_installed AFTER UPDATE OF outgoing,incoming ON network_links
           WHEN NEW.peer=OLD.peer AND NEW.peer_key=OLD.peer_key AND NEW.outgoing<>OLD.outgoing AND NEW.incoming<>OLD.incoming
           BEGIN UPDATE link_repair_ancestry SET successor_out=NEW.outgoing,successor_in=NEW.incoming
             WHERE peer=OLD.peer AND old_outgoing=OLD.outgoing AND old_incoming=OLD.incoming AND successor_out IS NULL
               AND EXISTS(SELECT 1 FROM data_link_repairs WHERE peer=OLD.peer AND peer_key=OLD.peer_key
                          AND old_outgoing=OLD.outgoing AND old_incoming=OLD.incoming); END;
         CREATE TABLE IF NOT EXISTS link_repair_schedule(
           peer TEXT PRIMARY KEY,due INTEGER NOT NULL,attempts INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS link_repair_probes(
           peer TEXT PRIMARY KEY,scope BLOB NOT NULL,local_head INTEGER NOT NULL,local_digest BLOB NOT NULL,
           base_sequence INTEGER NOT NULL,base_digest BLOB NOT NULL,receipt BLOB NOT NULL,expires INTEGER NOT NULL);
         CREATE VIEW IF NOT EXISTS current_link_repair_probes AS
           SELECT p.* FROM link_repair_probes p JOIN network_links l USING(peer)
           JOIN streams s ON s.group_id=l.outgoing AND s.head=p.local_head AND s.head_hash=p.local_digest
           JOIN stream_confirmed c ON c.group_id=l.outgoing AND c.sequence=p.base_sequence AND c.digest=p.base_digest;
         CREATE VIEW IF NOT EXISTS link_repair_work AS
           SELECT peer,NULL AS expires FROM current_data_link_incidents
           UNION ALL SELECT peer,expires FROM current_link_repair_probes;",
    )?;
    Ok(())
}

pub(super) fn reserve_due(db: &Connection, at: i64) -> Result<Option<String>> {
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let peer: Option<String> = tx
        .query_row(
            "SELECT i.peer FROM link_repair_work i LEFT JOIN link_repair_schedule s USING(peer)
             WHERE (i.expires IS NULL OR i.expires>?1) AND COALESCE(s.due,0)<=?1
             ORDER BY COALESCE(s.due,0),i.peer LIMIT 1",
            [at],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(peer) = &peer {
        tx.execute("INSERT INTO link_repair_schedule(peer,due,attempts) VALUES(?1,?2+2,1)
              ON CONFLICT(peer) DO UPDATE SET due=?2+(1 << MIN(attempts+1,5)),attempts=MIN(attempts+1,5)",
                   params![peer,at])?;
    }
    tx.commit()?;
    Ok(peer)
}

#[derive(Clone)]
pub(super) struct Pair {
    pub(super) id: Uuid,
    pub(super) peer: String,
    pub(super) peer_key: PublicKey,
    pub(super) local_key: PublicKey,
    pub(super) outgoing: Vec<u8>,
    pub(super) incoming: Vec<u8>,
    local_interval: u64,
    peer_interval: u64,
    local_first: bool,
    current: bool,
}

impl Pair {
    pub(super) fn installed(store: &Store, peer: &str) -> Result<Self> {
        store.require_node_delivery()?;
        let me = store.local_node_id();
        ensure!(peer != me, "invalid repair peer");
        let (peer_key, outgoing, incoming): (PublicKey, Vec<u8>, Vec<u8>) = store.db.query_row(
            "SELECT peer_key,outgoing,incoming FROM network_links WHERE peer=?1",
            [peer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let state = store.identity.state(&store.db)?;
        let local_key = store.identity.node.public_key();
        let at = now();
        network::active_peer(&state, me, &local_key, at)?;
        network::active_peer(&state, peer, &peer_key, at)?;
        let mut pair = Self {
            id: Uuid::nil(),
            peer: peer.into(),
            peer_key,
            local_key,
            outgoing,
            incoming,
            local_interval: state
                .data_revision_floor(me)
                .context("local transport unavailable")?,
            peer_interval: state
                .data_revision_floor(peer)
                .context("peer transport unavailable")?,
            local_first: me < peer,
            current: true,
        };
        pair.id = pair.binding(store);
        Ok(pair)
    }

    fn binding(&self, store: &Store) -> Uuid {
        let local_epoch = self.local_interval.to_be_bytes();
        let peer_epoch = self.peer_interval.to_be_bytes();
        let local = (
            store.local_node_id(),
            &self.local_key,
            local_epoch,
            &self.outgoing,
        );
        let peer = (
            self.peer.as_str(),
            &self.peer_key,
            peer_epoch,
            &self.incoming,
        );
        let (a, b) = if self.local_first {
            (local, peer)
        } else {
            (peer, local)
        };
        scoped_id(
            b"gent/link-repair/pair/v1\0",
            &[
                store.config.cluster.id.as_bytes(),
                a.0.as_bytes(),
                a.1,
                &a.2,
                a.3,
                b.0.as_bytes(),
                b.1,
                &b.2,
                b.3,
            ],
        )
    }

    // Follow completed local CAS operations backwards from the *currently installed* pair.
    // An archived group's existence or a claim by a peer alone is insufficient.
    pub(super) fn proof_pair(&self, store: &Store, id: Uuid) -> Result<Self> {
        let mut proof = self.clone();
        if id != self.id {
            (proof.outgoing, proof.incoming) = store.db.query_row(
                "WITH RECURSIVE prior(scope,o,i) AS (
                   SELECT scope,old_outgoing,old_incoming FROM link_repair_ancestry
                     WHERE peer=?1 AND successor_out=?2 AND successor_in=?3
                   UNION SELECT a.scope,a.old_outgoing,a.old_incoming FROM link_repair_ancestry a
                     JOIN prior ON a.successor_out=prior.o AND a.successor_in=prior.i WHERE a.peer=?1)
                 SELECT o,i FROM prior WHERE scope=?4",
                params![self.peer,self.outgoing,self.incoming,id.as_bytes()], |r| Ok((r.get(0)?,r.get(1)?)))
                .optional()?.context("repair proof pair is not an installed ancestor")?;
            proof.id = proof.binding(store);
            proof.current = false;
            ensure!(proof.id == id, "repair proof pair authority changed");
        }
        Ok(proof)
    }

    pub(super) fn probe_claim(&self, db: &Connection, seed: Uuid) -> Result<Claim> {
        let (head, digest, wire): (u64, Digest, Vec<u8>) = db
            .query_row(
                "SELECT local_head,local_digest,receipt FROM current_link_repair_probes
                 WHERE peer=?1 AND scope=?2 AND expires>?3",
                params![self.peer, self.id.as_bytes(), now()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .context("no current repair evidence")?;
        let receipt = Receipt::decode(&wire)?;
        ensure!(
            receipt.sequence() <= head && self.selected(db)?.is_none(),
            "invalid pending repair probe"
        );
        Ok(Claim {
            pair: self.id,
            seed,
            writer: true,
            head,
            digest,
            receipt,
        })
    }

    pub(super) fn seed(&self, tx: &Connection) -> Result<Uuid> {
        if let Some(seed) = tx
            .query_row(
                "SELECT seed FROM link_repair_sessions WHERE peer=?1 AND scope=?2",
                params![self.peer, self.id.as_bytes()],
                |r| r.get::<_, [u8; 16]>(0),
            )
            .optional()?
        {
            return Ok(Uuid::from_bytes(seed));
        }
        ensure!(self.current, "repair has been superseded");
        let seed = Uuid::new_v4();
        tx.execute(
            "INSERT OR REPLACE INTO link_repair_sessions(peer,scope,seed) VALUES(?1,?2,?3)",
            params![self.peer, self.id.as_bytes(), seed.as_bytes()],
        )?;
        Ok(seed)
    }

    pub(super) fn generation(&self, remote_base: Uuid, local: Uuid, remote: Uuid) -> Uuid {
        let a = (self.id, local);
        let b = (remote_base, remote);
        let (a, b) = if self.local_first { (a, b) } else { (b, a) };
        scoped_id(
            b"gent/link-repair/generation/v1\0",
            &[
                a.0.as_bytes(),
                a.1.as_bytes(),
                b.0.as_bytes(),
                b.1.as_bytes(),
            ],
        )
    }

    pub(super) fn selected(&self, db: &Connection) -> Result<Option<Uuid>> {
        let bytes = db.query_row(
            "SELECT generation FROM data_link_repairs WHERE peer=?1 AND peer_key=?2 AND local_key=?3
             AND local_interval=?4 AND peer_interval=?5 AND old_outgoing=?6 AND old_incoming=?7",
            params![self.peer,self.peer_key,self.local_key,self.local_interval,self.peer_interval,self.outgoing,self.incoming],
            |r| r.get::<_,[u8;16]>(0)).optional()?;
        Ok(bytes.map(Uuid::from_bytes))
    }

    pub(super) fn select(&self, store: &Store, tx: &Connection, generation: Uuid) -> Result<()> {
        if let Some(saved) = self.selected(tx)? {
            ensure!(
                saved == generation,
                "repair generation conflicts with prior selection"
            );
            return Ok(());
        }
        ensure!(
            self.current,
            "cannot replace a selected repair generation from a retired link"
        );
        // An interval change can supersede a pending selection before either
        // group is installed. Only this exchange may record the next cutover.
        tx.execute(
            "DELETE FROM link_repair_ancestry WHERE peer=?1 AND successor_out IS NULL AND successor_in IS NULL",
            [&self.peer],
        )?;
        let count: u32 = tx.query_row(
            "SELECT count(*) FROM link_repair_ancestry WHERE peer=?1",
            [&self.peer],
            |r| r.get(0),
        )?;
        ensure!(count < 1024, "repair ancestry capacity exhausted");
        tx.execute("INSERT INTO link_repair_ancestry(peer,scope,old_outgoing,old_incoming) VALUES(?1,?2,?3,?4)",
                   params![self.peer,self.id.as_bytes(),self.outgoing,self.incoming])?;
        let local_restored = tx
            .prepare_cached("SELECT 1 FROM current_data_link_incidents WHERE peer=?1")?
            .exists([&self.peer])?;
        network::restore::fence(
            tx,
            &store.identity.state(tx)?,
            store.local_node_id(),
            &self.peer,
            &self.outgoing,
            &self.incoming,
            local_restored,
        )?;
        tx.execute("INSERT OR REPLACE INTO data_link_repairs(peer,peer_key,local_key,local_interval,peer_interval,old_outgoing,old_incoming,generation)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![self.peer,self.peer_key,self.local_key,self.local_interval,self.peer_interval,self.outgoing,self.incoming,generation.as_bytes()])?;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn due_peers_progress_while_an_older_peer_is_offline() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE network_links(peer,peer_key,outgoing,incoming);
        CREATE TABLE streams(group_id,head,head_hash);
        CREATE TABLE stream_confirmed(group_id,sequence,digest);
        CREATE TABLE current_data_link_incidents(peer TEXT PRIMARY KEY);
        INSERT INTO current_data_link_incidents VALUES('a'),('b'),('c'),('d');",
    )?;
    schema(&db)?;
    // Three retired pairs left retry rows in the backup. The fourth peer
    // has never needed a repair. Each gets a turn before any repeated try.
    db.execute_batch("INSERT INTO link_repair_schedule VALUES('a',10,2),('b',11,3),('c',12,5);")?;
    for expected in ["d", "a", "b", "c"] {
        assert_eq!(reserve_due(&db, 100)?.as_deref(), Some(expected));
    }
    assert_eq!(reserve_due(&db, 101)?, None);
    assert_eq!(reserve_due(&db, 102)?.as_deref(), Some("d"));
    assert_eq!(reserve_due(&db, 104)?, None);
    assert_eq!(reserve_due(&db, 108)?.as_deref(), Some("d"));
    assert_eq!(reserve_due(&db, 108)?.as_deref(), Some("a"));
    Ok(())
}
