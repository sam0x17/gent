//! Probe disputed writer history and rotate a native link after authenticated rollback.
//! The peer must answer a fresh challenge before either side selects new MLS bootstrap IDs.
use super::*;
use gent_crypto::{
    Digest, PublicKey,
    peer::direct,
    scoped_id,
    stream::{Packet, Receipt},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod history;
mod storage;
use storage::Pair;

pub(crate) const MAGIC: &[u8; 5] = b"GNRP\x01";
pub(crate) const MAX_WIRE_BYTES: usize = 16 * 1024;
const RESPONSE_LIMIT: usize = 4096;
const LIFETIME: i64 = 120;

pub(crate) use storage::schema;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    pair: Uuid,
    seed: Uuid,
    writer: bool,
    head: u64,
    digest: Digest,
    receipt: Receipt,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    claim: Claim,
    challenge: Option<Echo>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Echo {
    token: Uuid,
    responder_base: Uuid,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Answer {
    Challenge { echo: Echo, witness: Receipt },
    Selected { seed: Uuid, generation: Uuid },
}

fn request_group(claim: &Claim) -> Result<Uuid> {
    Ok(scoped_id(
        b"gent/link-repair/claim/v1\0",
        &[&serde_json::to_vec(claim)?],
    ))
}

fn response_group(wire: &[u8]) -> Uuid {
    scoped_id(b"gent/link-repair/answer/v1\0", &[wire])
}

fn encode_request(store: &Store, pair: &Pair, request: &Request) -> Result<Vec<u8>> {
    let group = request_group(&request.claim)?;
    let packet = direct::seal(
        &store.identity.node,
        &pair.peer_key,
        group.as_bytes(),
        &serde_json::to_vec(request)?,
    )?;
    let mut wire = MAGIC.to_vec();
    wire.extend(packet.encode()?);
    ensure!(wire.len() <= MAX_WIRE_BYTES, "repair request too large");
    Ok(wire)
}

fn decode_request(store: &Store, peer_key: &PublicKey, wire: &[u8]) -> Result<Request> {
    ensure!(wire.len() <= MAX_WIRE_BYTES, "repair request too large");
    let packet = Packet::decode(
        wire.strip_prefix(MAGIC)
            .context("unknown repair protocol")?,
    )?;
    let bytes = direct::open(&store.identity.node, peer_key, &packet)?;
    let request: Request = serde_json::from_slice(&bytes)?;
    ensure!(
        request_group(&request.claim)?.as_bytes() == packet.group() && !request.claim.seed.is_nil(),
        "invalid repair request binding"
    );
    Ok(request)
}

struct LocalClaim {
    claim: Claim,
    frozen: (u64, Digest),
    probing: bool,
}

impl Store {
    /// A conflicting ACK can be followed by a valid retry. Keep one short-lived
    /// probe per pinned pair, outside the incident and application fence tables.
    pub(super) fn probe_writer_conflict(
        &self,
        peer: &str,
        frozen: (u64, Digest),
        receipt: &Receipt,
    ) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let pair = Pair::installed(self, peer)?;
        ensure!(
            receipt.group() == pair.outgoing && self.data_peer(&tx, receipt.group(), true)? == peer,
            "disputed writer link changed"
        );
        let at = now();
        // Repeated observations cannot refresh the lifetime, replace a live
        // challenge, or bypass the per-peer retry schedule.
        if tx.prepare_cached(
            "SELECT 1 FROM current_link_repair_probes WHERE peer=?1 AND scope=?2 AND expires>?3"
        )?.exists(params![peer, pair.id.as_bytes(), at])? {
            return Ok(());
        }
        let base = history::fork_base(self, &pair, frozen, receipt)?;
        tx.execute(
            "INSERT OR REPLACE INTO link_repair_probes(peer,scope,local_head,local_digest,base_sequence,base_digest,receipt,expires)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![peer,pair.id.as_bytes(),frozen.0,frozen.1,base.sequence(),base.digest(),receipt.encode()?,at+LIFETIME],
        )?;
        // Two different local heads can yield the same wire claim (same
        // checkpoint and disputed receipt). Never reuse the prior ciphertext.
        tx.execute(
            "UPDATE link_repair_sessions SET outbound=NULL,outbound_claim=NULL,echo=NULL,remote_base=NULL,until=0 WHERE peer=?1",
            [peer],
        )?;
        tx.commit()?;
        self.sync_health.link_repair.notify_one();
        Ok(())
    }

    fn repair_claim(&self, pair: &Pair, seed: Uuid) -> Result<LocalClaim> {
        let incident = self.data_link_rollback(&pair.peer)?;
        let probing = incident.is_none();
        let claim = if let Some(incident) = incident {
            ensure!(
                pair.peer_key == incident.peer_key
                    && pair.outgoing == incident.outgoing
                    && pair.incoming == incident.incoming,
                "repair incident link changed"
            );
            Claim {
                pair: pair.id,
                seed,
                writer: incident.local_writer,
                head: incident.local_head,
                digest: incident.local_digest,
                receipt: incident.receipt,
            }
        } else {
            pair.probe_claim(&self.db, seed)?
        };
        Ok(LocalClaim {
            frozen: (claim.head, claim.digest),
            claim: history::local(self, pair, claim)?,
            probing,
        })
    }

    pub(crate) fn next_repair_request(&self) -> Result<Option<(Uuid, Vec<u8>)>> {
        let at = now();
        // The retry slot is committed even if this peer is offline, unsupported or no longer authorized.
        let Some(peer) = storage::reserve_due(&self.db, at)? else {
            return Ok(None);
        };
        let tx = self.db.unchecked_transaction()?;
        let pair = Pair::installed(self, &peer)?;
        if pair.selected(&tx)?.is_some() {
            return Ok(None);
        }
        let seed = pair.seed(&tx)?;
        let request = Request {
            claim: self.repair_claim(&pair, seed)?.claim,
            challenge: None,
        };
        let claim_id = request_group(&request.claim)?;
        let (wire, until, saved_claim): (Option<Vec<u8>>, i64, Option<[u8; 16]>) = tx.query_row(
            "SELECT outbound,until,outbound_claim FROM link_repair_sessions WHERE peer=?1",
            [&peer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let wire = if let Some(wire) =
            wire.filter(|_| at < until && saved_claim.as_ref() == Some(claim_id.as_bytes()))
        {
            wire
        } else {
            let wire = encode_request(self, &pair, &request)?;
            tx.execute("UPDATE link_repair_sessions SET outbound=?2,outbound_claim=?3,until=?4,echo=NULL WHERE peer=?1",
                       params![peer,wire,claim_id.as_bytes(),at+LIFETIME])?;
            wire
        };
        tx.commit()?;
        Ok(Some((Uuid::parse_str(&peer)?, wire)))
    }

    pub(crate) fn accept_repair_request(&self, peer: &str, wire: &[u8]) -> Result<Vec<u8>> {
        let tx = self.db.unchecked_transaction()?;
        let installed = Pair::installed(self, peer)?;
        let request = decode_request(self, &installed.peer_key, wire)?;
        let proof = installed.proof_pair(self, request.claim.pair)?;
        let pair = installed;
        let witness = history::remote(self, &proof, &request.claim)?;
        let seed = pair.seed(&tx)?;
        let claim_id = request_group(&request.claim)?;
        let at = now();
        let (issued, token, expires): (Option<[u8; 16]>, Option<[u8; 16]>, i64) = tx.query_row(
            "SELECT inbound_claim,token,expires FROM link_repair_sessions WHERE peer=?1",
            [peer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let issued = issued.map(Uuid::from_bytes);
        let current = token
            .map(Uuid::from_bytes)
            .filter(|_| issued == Some(claim_id) && at < expires);
        let answer = if let Some(echo) = request.challenge {
            ensure!(
                echo.responder_base == pair.id && current == Some(echo.token),
                "repair challenge expired or installed pair changed"
            );
            let generation = pair.generation(proof.id, seed, request.claim.seed);
            pair.select(self, &tx, generation)?;
            Answer::Selected { seed, generation }
        } else {
            let token = if let Some(token) = current {
                token
            } else {
                ensure!(
                    issued.is_none() || at >= expires || issued == Some(claim_id),
                    "another repair challenge is pending"
                );
                let token = Uuid::new_v4();
                tx.execute("UPDATE link_repair_sessions SET inbound_claim=?2,token=?3,expires=?4 WHERE peer=?1",
                           params![peer,claim_id.as_bytes(),token.as_bytes(),at+LIFETIME])?;
                token
            };
            Answer::Challenge {
                echo: Echo {
                    token,
                    responder_base: pair.id,
                },
                witness,
            }
        };
        let group = response_group(wire);
        let response = direct::seal(
            &self.identity.node,
            &pair.peer_key,
            group.as_bytes(),
            &serde_json::to_vec(&answer)?,
        )?
        .encode()?;
        ensure!(
            response.len() <= RESPONSE_LIMIT,
            "repair response too large"
        );
        tx.commit()?;
        self.sync_wakeup.notify_one();
        Ok(response)
    }

    pub(crate) fn confirm_repair_request(
        &self,
        peer: &str,
        wire: &[u8],
        response: &[u8],
    ) -> Result<()> {
        ensure!(
            wire.len() <= MAX_WIRE_BYTES && response.len() <= RESPONSE_LIMIT,
            "repair exchange too large"
        );
        let tx = self.db.unchecked_transaction()?;
        let pair = Pair::installed(self, peer)?;
        let (seed, awaiting_selection, claim_id, remote_base) = tx
            .query_row(
                "SELECT seed,echo IS NOT NULL,outbound_claim,remote_base FROM link_repair_sessions
                 WHERE peer=?1 AND scope=?2 AND outbound=?3 AND until>?4",
                params![peer, pair.id.as_bytes(), wire, now()],
                |row| {
                    Ok((
                        Uuid::from_bytes(row.get(0)?),
                        row.get::<_, bool>(1)?,
                        Uuid::from_bytes(row.get(2)?),
                        row.get::<_, Option<[u8; 16]>>(3)?.map(Uuid::from_bytes),
                    ))
                },
            )
            .optional()?
            .context("repair response has no current request")?;
        let LocalClaim {
            claim,
            frozen,
            probing,
        } = self.repair_claim(&pair, seed)?;
        ensure!(
            request_group(&claim)? == claim_id && !(probing && awaiting_selection),
            "repair evidence changed"
        );
        let packet = Packet::decode(response)?;
        ensure!(
            packet.group() == response_group(wire).as_bytes(),
            "repair response belongs to another request"
        );
        let body = direct::open(&self.identity.node, &pair.peer_key, &packet)?;
        match serde_json::from_slice::<Answer>(&body)? {
            Answer::Challenge {
                echo: reply,
                witness,
            } => {
                ensure!(
                    !awaiting_selection && !reply.token.is_nil() && !reply.responder_base.is_nil(),
                    "unexpected repair challenge"
                );
                history::check_challenge(self, &pair, frozen, &claim, &witness)?;
                if probing {
                    ensure!(
                        self.fence_data_link(&tx, peer, true, frozen.0, frozen.1, &claim.receipt)?,
                        "disputed writer link changed before fencing"
                    );
                }
                let token = reply.token;
                let remote_base = reply.responder_base;
                let wire = encode_request(
                    self,
                    &pair,
                    &Request {
                        claim,
                        challenge: Some(reply),
                    },
                )?;
                tx.execute(
                    "UPDATE link_repair_sessions SET outbound=?2,echo=?3,remote_base=?4 WHERE peer=?1",
                    params![peer, wire, token.as_bytes(),remote_base.as_bytes()],
                )?;
                tx.execute(
                    "UPDATE link_repair_schedule SET due=0,attempts=0 WHERE peer=?1",
                    [peer],
                )?;
            }
            Answer::Selected {
                seed: remote,
                generation,
            } => {
                ensure!(
                    awaiting_selection
                        && !remote.is_nil()
                        && generation
                            == pair.generation(
                                remote_base.context("missing repair peer base")?,
                                seed,
                                remote
                            ),
                    "invalid selected repair generation"
                );
                pair.select(self, &tx, generation)?;
            }
        }
        tx.commit()?;
        if probing {
            self.sync_health.link_repair.notify_one();
        }
        self.sync_wakeup.notify_one();
        Ok(())
    }
}
