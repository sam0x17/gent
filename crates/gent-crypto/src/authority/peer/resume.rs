//! A restricted member signs a canonical public delta, never arbitrary ciphertext.
//! A standalone checkpoint carries the last full writer signature and exactly
//! the information needed to reverse and replay the consecutive resume deltas.
use super::*;
use crate::configuration_log;

pub(super) const MAX_STEPS: usize = 1024;
pub(crate) const MAX_PROOF_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    base_peer: Authority,
    base_previous: Digest,
    base_generation: u64,
    steps: Vec<Step>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    commit: Commit,
    previous_suspension: u64,
}

impl Proof {
    /// Reconstruct the original writer-signed state, then replay every delta
    /// and compare the complete resulting configuration to the supplied state.
    pub(crate) fn verify(&self, signed: &SignedState, anchor: &TrustAnchor) -> Result<Checkpoint> {
        ensure!(
            (1..=MAX_STEPS).contains(&self.steps.len()),
            "invalid resume history length"
        );
        let mut state = signed.state.clone();
        state.revision = self
            .base_peer
            .header
            .previous
            .sequence
            .checked_add(1)
            .context("invalid resume baseline")?;
        state.previous = Some(self.base_previous);
        state.peer = Some(self.base_peer.clone());
        state.suspension_generation = self.base_generation;
        let mut unique = BTreeSet::new();
        for step in &self.steps {
            let delta = step
                .commit
                .resume
                .as_ref()
                .context("missing resume delta")?;
            ensure!(unique.insert(&delta.target), "duplicate resume target");
            let member = state
                .nodes
                .get_mut(&delta.target)
                .context("unknown resume target")?;
            member.suspended = true;
            member.suspension_revision = step.previous_suspension;
        }
        let base = SignedState {
            state,
            signature: signed.signature.clone(),
            resume_proof: None,
        };
        let mut checkpoint = base.verify(anchor)?;
        let mut state = base.state;
        let mut head = self.steps[0].commit.header.previous.clone();
        ensure!(
            head.write_key == self.base_peer.header.next_write_key,
            "resume baseline write key mismatch"
        );
        for step in &self.steps {
            let (next_head, next_checkpoint) =
                advance(&mut state, &checkpoint, &head, &step.commit)?;
            checkpoint = next_checkpoint;
            head = next_head;
        }
        ensure!(
            encode(&signed.state, MAX_STATE_BYTES)? == encode(&state, MAX_STATE_BYTES)?,
            "resume result does not match its proof"
        );
        Ok(checkpoint)
    }
}

impl VerifiedState {
    pub fn resume_records(&self) -> impl Iterator<Item = &Commit> {
        self.signed
            .resume_proof
            .iter()
            .flat_map(|proof| proof.steps.iter().map(|step| &step.commit))
    }

    pub fn resume_base_revision(&self) -> u64 {
        self.signed
            .resume_proof
            .as_ref()
            .map_or(self.checkpoint.revision, |proof| {
                proof.base_peer.header.previous.sequence + 1
            })
    }

    pub fn resume_commit(
        &self,
        node: &NodeIdentity,
        header: Header,
        target: &str,
        at_revision: u64,
    ) -> Result<Commit> {
        let commit = node.sign_resume(header, target, at_revision)?;
        let mut state = self.state().clone();
        advance(
            &mut state,
            self.checkpoint(),
            &commit.header.previous,
            &commit,
        )?;
        Ok(commit)
    }

    pub fn apply_resume_commit(&mut self, commit: &Commit, head: &Head) -> Result<Head> {
        let delta = commit.resume.as_ref().context("missing resume delta")?;
        let state = self.state();
        let step = Step {
            commit: commit.clone(),
            previous_suspension: state
                .nodes
                .get(&delta.target)
                .context("unknown resume target")?
                .suspension_revision,
        };
        let mut next = state.clone();
        let (next_head, checkpoint) = advance(&mut next, &self.checkpoint, head, commit)?;
        let proof = match &mut self.signed.resume_proof {
            Some(proof) => proof,
            None => self.signed.resume_proof.insert(Proof {
                base_peer: self
                    .signed
                    .state
                    .peer
                    .clone()
                    .context("resume requires peer authority")?,
                base_previous: self
                    .signed
                    .state
                    .previous
                    .context("missing previous checkpoint")?,
                base_generation: self.signed.state.suspension_generation,
                steps: Vec::new(),
            }),
        };
        ensure!(
            proof.steps.len() < MAX_STEPS,
            "resume history exceeds member limit"
        );
        proof.steps.push(step);
        self.signed.state = next;
        self.checkpoint = checkpoint;
        Ok(next_head)
    }
}

fn advance(
    state: &mut ClusterState,
    checkpoint: &Checkpoint,
    head: &Head,
    commit: &Commit,
) -> Result<(Head, Checkpoint)> {
    let header = &commit.header;
    let delta = commit.resume.as_ref().context("not a resume delta")?;
    let previous = state
        .peer
        .as_ref()
        .context("resume requires peer authority")?;
    ensure!(
        header.cluster == state.cluster_id
            && head == &header.previous
            && head.sequence == checkpoint.revision
            && head.write_key == previous.header.next_write_key,
        "resume does not extend the current committed head"
    );
    let receipt = configuration_log::verify(commit)?;
    let origin = state
        .nodes
        .get(&header.origin)
        .context("resume origin unavailable")?;
    let target = state
        .nodes
        .get(&delta.target)
        .context("resume target unavailable")?;
    log::authorize_resume(
        commit,
        origin.signing_key,
        state.data_revision_floor(&header.origin),
        target.suspended.then_some(target.transport_interval()),
    )?;
    let edit = gent_protocol::ConfigurationEdit::SetNodeSuspended {
        node_id: delta.target.clone(),
        suspended: false,
        at_revision: Some(delta.at_revision),
    };
    let fingerprint = format!("{:x}", Sha256::digest(serde_json::to_vec(&edit)?));
    let next_revision = receipt.head.sequence;
    let target = state.nodes.get_mut(&delta.target).unwrap();
    target.suspended = false;
    target.suspension_revision = next_revision;
    state.revision = next_revision;
    state.previous = Some(checkpoint.state_hash);
    state.suspension_generation = next_revision;
    state.peer = Some(Authority {
        header: header.clone(),
        signer: delta.signer,
        migration: false,
        request: Some(Request {
            origin: header.origin.clone(),
            id: header.operation.clone(),
            fingerprint,
            rejection: None,
        }),
    });
    // A delta has only one possible result. Its checkpoint commits to that
    // result without rehashing the entire configuration at every replay step.
    let mut hash = Sha256::new();
    hash.update(b"gent/configuration-resume-checkpoint/v1\0");
    hash.update(checkpoint.state_hash);
    hash.update(receipt.head.digest);
    Ok((
        receipt.head,
        Checkpoint {
            revision: next_revision,
            state_hash: hash.finalize().into(),
        },
    ))
}
