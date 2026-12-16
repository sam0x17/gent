//! Repair witnesses authorize a new link only. Never confirm or advance the damaged stream.
use super::*;

fn stream_head(
    db: &Connection,
    pair: &Pair,
    claim: &Claim,
    local_claim: bool,
) -> Result<(u64, Digest)> {
    let local_writer = claim.writer == local_claim;
    let (group, writer_key, reader_key) = if local_writer {
        (&pair.outgoing, pair.local_key, pair.peer_key)
    } else {
        (&pair.incoming, pair.peer_key, pair.local_key)
    };
    let receipt = &claim.receipt;
    ensure!(
        receipt.group() == group && receipt.sequence() > claim.head,
        "repair lacks an ahead receipt"
    );
    receipt.verify(&reader_key)?;
    Ok(db.query_row(
        "SELECT head,head_hash FROM streams WHERE group_id=?1 AND purpose='data' AND writer_key=?2",
        params![group, writer_key],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

pub(super) fn fork_base(
    store: &Store,
    pair: &Pair,
    frozen: (u64, Digest),
    receipt: &Receipt,
) -> Result<Receipt> {
    encrypted::ordered::confirmation::fork_base(
        &store.db,
        &store.identity.node,
        &pair.peer,
        &pair.peer_key,
        frozen,
        receipt,
        now() as u64,
    )
}

pub(super) fn local(store: &Store, pair: &Pair, mut claim: Claim) -> Result<Claim> {
    let frozen = (claim.head, claim.digest);
    if claim.writer && claim.receipt.sequence() <= claim.head {
        // Compare the remote witness to the last authenticated common position.
        // Keep the actual frozen head pinned across the entire handshake.
        let base = fork_base(store, pair, frozen, &claim.receipt)?;
        claim.head = base.sequence();
        claim.digest = base.digest();
    }
    ensure!(
        stream_head(&store.db, pair, &claim, true)? == frozen,
        "local rollback head changed"
    );
    Ok(claim)
}

/// The signed challenge reports the reader's current head. A later head
/// matching our batch disproves the need to fence, even after a bad ACK.
pub(super) fn check_challenge(
    store: &Store,
    pair: &Pair,
    frozen: (u64, Digest),
    claim: &Claim,
    witness: &Receipt,
) -> Result<()> {
    check_witness(pair, claim, witness, true)?;
    if claim.receipt.sequence() > frozen.0 {
        // An ordinary ahead incident already fenced the link.
        return Ok(());
    }
    ensure!(
        witness.sequence() > claim.receipt.sequence()
            || (witness.sequence() == claim.receipt.sequence()
                && witness.digest() == claim.receipt.digest()),
        "reader witness does not cover the disputed receipt"
    );
    if witness.sequence() > claim.receipt.sequence() && witness.sequence() <= frozen.0 {
        fork_base(store, pair, frozen, witness)?;
    }
    Ok(())
}

pub(super) fn remote(store: &Store, pair: &Pair, claim: &Claim) -> Result<Receipt> {
    let db = &store.db;
    let (head, digest) = stream_head(db, pair, claim, false)?;
    let receipt = &claim.receipt;
    ensure!(
        head >= receipt.sequence(),
        "repair ahead of independent peer history"
    );
    if claim.writer {
        // The restored writer may already have forked. Authenticate this reader's *current*
        // committed head even when old positions have fallen out of its digest window.
        return store
            .identity
            .node
            .sign_stream_receipt(receipt.group(), head, digest);
    }

    // This endpoint is the healthy writer. Its saved confirmed checkpoint already matched
    // committed ciphertext before retirement; it can outlive the digests for both claims.
    let confirmed: Option<(u64, Digest, Vec<u8>)> = db
        .query_row(
            "SELECT sequence,digest,receipt FROM stream_confirmed WHERE group_id=?1 AND reader=?2 AND reader_key=?3
         AND sequence>?4 AND sequence<=?5",
            params![receipt.group(), pair.peer, pair.peer_key, claim.head, head],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        )
        .optional()?;
    if let Some((sequence, confirmed_digest, bytes)) = confirmed {
        let saved = Receipt::decode(&bytes)?;
        check_witness(pair, claim, &saved, false)?;
        ensure!(
            saved.sequence() == sequence
                && saved.digest() == confirmed_digest
                && (sequence != head || confirmed_digest == digest),
            "saved repair witness conflicts with confirmed history"
        );
        return Ok(saved);
    }
    let known = if receipt.sequence() == head {
        Some(digest)
    } else {
        db.query_row(
            "SELECT digest FROM stream_seen WHERE group_id=?1 AND sequence=?2",
            params![receipt.group(), receipt.sequence()],
            |r| r.get(0),
        )
        .optional()?
    };
    if let Some(known) = known {
        ensure!(
            known == receipt.digest(),
            "repair receipt conflicts with writer history"
        );
    } else {
        let bytes: Vec<u8> = db
            .query_row(
                "SELECT packet FROM stream_outbox WHERE group_id=?1 AND sequence=?2
            AND length(packet)>0",
                params![receipt.group(), receipt.sequence()],
                |r| r.get(0),
            )
            .optional()?
            .context("repair receipt lacks independent writer history")?;
        let packet = Packet::decode(&bytes)?;
        packet.verify(&pair.local_key)?;
        ensure!(
            packet.group() == receipt.group()
                && packet.sequence() == receipt.sequence()
                && packet.digest()? == receipt.digest(),
            "repair receipt conflicts with writer packet"
        );
    }
    Ok(receipt.clone())
}

fn check_witness(pair: &Pair, claim: &Claim, witness: &Receipt, requester: bool) -> Result<()> {
    ensure!(
        witness.group() == claim.receipt.group() && witness.sequence() > claim.head,
        "peer did not witness a later position on the damaged stream"
    );
    let reader_key = if claim.writer == requester {
        pair.peer_key
    } else {
        pair.local_key
    };
    witness.verify(&reader_key)
}
