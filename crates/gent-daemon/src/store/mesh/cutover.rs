//! Only the authenticated repair handshake can authorize replacing an installed
//! data link. Keep its old pair pinned until both new MLS directions are ready.
use super::*;

pub(super) fn schema(db: &Connection) -> Result<()> {
    // The handshake owns data_link_repairs. Committing its selection immediately
    // fences both old directions, before a mesh worker has seen the row.
    db.execute_batch(
        "CREATE VIEW IF NOT EXISTS pending_mesh_repairs AS
        SELECT r.* FROM data_link_repairs r JOIN network_links l USING(peer,peer_key)
        WHERE l.outgoing=r.old_outgoing AND l.incoming=r.old_incoming;",
    )?;
    Ok(())
}

/// A repair selected for an earlier signed interval cannot authorize bootstrap
/// on the original deterministic mailboxes after a suspend/resume.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Original,
    Selected(Uuid),
    Obsolete,
}

impl Scope {
    pub(super) fn direct(self, state: &VerifiedState) -> bool {
        match self {
            Self::Original => state.state().peer.is_some(),
            Self::Selected(_) => true,
            Self::Obsolete => false,
        }
    }
}

pub(super) fn scope(db: &Connection, state: &VerifiedState, a: &str, b: &str) -> Result<Scope> {
    let nodes = &state.state().nodes;
    let (Some(ak), Some(bk), Some(af), Some(bf)) = (
        nodes.get(a),
        nodes.get(b),
        state.data_revision_floor(a),
        state.data_revision_floor(b),
    ) else {
        return Ok(Scope::Obsolete);
    };
    // Envelopes are inspected in either direction. A forwarding owner has no
    // repair selection for another pair, even when it repairs its own links.
    let selected = db
        .prepare_cached(
            "SELECT generation, CASE WHEN peer=?1 THEN peer_interval=?4 AND local_interval=?5
                 ELSE peer_interval=?5 AND local_interval=?4 END
         FROM data_link_repairs WHERE (peer=?1 AND peer_key=?2 AND local_key=?3)
             OR (peer=?6 AND peer_key=?3 AND local_key=?2)",
        )?
        .query_row(params![a, ak.signing_key, bk.signing_key, af, bf, b], |r| {
            Ok((r.get::<_, [u8; 16]>(0)?, r.get::<_, bool>(1)?))
        })
        .optional()?;
    Ok(match selected {
        Some((id, true)) => Scope::Selected(Uuid::from_bytes(id)),
        Some((_, false)) => Scope::Obsolete,
        None => Scope::Original,
    })
}

pub(super) fn setup_link(db: &Connection, state: &VerifiedState, a: &str, b: &str) -> Result<Uuid> {
    let base = link_id(state, a, b)?;
    match scope(db, state, a, b)? {
        Scope::Original => Ok(base),
        Scope::Selected(id) => Ok(scoped_id(
            b"gent/mesh-repair-setup/v1\0",
            &[base.as_bytes(), id.as_bytes()],
        )),
        Scope::Obsolete => anyhow::bail!("mesh repair authority or interval changed"),
    }
}

pub(super) fn pending(db: &Connection, peer: &str) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT 1 FROM pending_mesh_repairs WHERE peer=?1")?
        .exists([peer])?)
}
pub(super) fn verify_welcome(
    db: &Connection,
    setup: Uuid,
    me: &str,
    packet: &Packet,
) -> Result<()> {
    use openmls::{
        ciphersuite::hash_ref::make_key_package_ref,
        prelude::{MlsMessageBodyIn, MlsMessageIn, tls_codec::Deserialize as _},
    };
    let request = signal_package(setup, me);
    let package: Vec<u8> = db.query_row(
        "SELECT bytes FROM key_packages WHERE id=?1",
        [request.to_string()],
        |r| r.get(0),
    )?;
    let MlsMessageBodyIn::Welcome(welcome) =
        MlsMessageIn::tls_deserialize_exact(packet.ciphertext())?.extract()
    else {
        anyhow::bail!("expected repair Welcome")
    };
    let expected = make_key_package_ref(
        &package,
        welcome.ciphersuite(),
        &openmls_rust_crypto::RustCrypto::default(),
    )?;
    ensure!(
        welcome.secrets().len() == 1 && welcome.secrets()[0].new_member() == expected,
        "Welcome does not address the repair generation"
    );
    Ok(())
}

/// The caller has verified each fresh stream's purpose, writer key and exact
/// native roster. The staging rows bind both groups to this repair's setup.
pub(in crate::store) fn install(
    session: &StoreSession<'_>,
    peer: &str,
    key: &[u8],
    outgoing: &[u8],
    incoming: &[u8],
) -> Result<()> {
    let db = session.db;
    let me = session.identity.node.id();
    ensure!(
        matches!(scope(db, &session.state, me, peer)?, Scope::Selected(_)),
        "repair authority or interval changed"
    );
    let stage = setup_link(db, &session.state, me, peer)?;
    let changed = db.execute(
        "UPDATE network_links AS l SET outgoing=?3,incoming=?4 WHERE peer=?1 AND peer_key=?2
         AND EXISTS(SELECT 1 FROM pending_mesh_repairs r JOIN mesh_peers m ON m.peer=r.peer
             WHERE r.peer=l.peer AND m.peer_key=l.peer_key AND m.link=?5 AND m.outgoing=?3 AND m.incoming=?4
             AND ?3 NOT IN (r.old_outgoing,r.old_incoming) AND ?4 NOT IN (r.old_outgoing,r.old_incoming))",
        params![peer, key, outgoing, incoming, stage.to_string()],
    )?;
    ensure!(
        changed == 1 && outgoing != incoming,
        "repair generation or installed pair changed"
    );
    // An idle peer can have dashboards to replay even with no chat traffic
    // to trigger capability negotiation on the replacement streams.
    db.execute(
        "INSERT OR IGNORE INTO presence_requests(peer) VALUES(?1)",
        [peer],
    )?;
    // Rebuild only this peer's registration inventory. The first fence on
    // the old pair already captured its queue. New chat events must survive.
    for sql in [
        "DELETE FROM network_announcements WHERE peer=?1",
        "DELETE FROM directory_frontiers WHERE peer=?1",
        "DELETE FROM directory_sync WHERE peer=?1",
        "DELETE FROM directory_push WHERE peer=?1",
    ] {
        db.execute(sql, [peer])?;
    }
    for agent in session
        .all_agents()?
        .into_iter()
        .filter(|a| session.local_node(&a.node_id) && session.state.may_exchange_data(&a.node_id))
    {
        let registration = session.registration(&agent.id)?;
        session.record_web_registration(&registration)?;
        let event = scoped_id(
            b"gent/mesh-repair-registration/v1\0",
            &[
                stage.as_bytes(),
                agent.id.as_bytes(),
                &registration.generation.to_be_bytes(),
            ],
        );
        session.queue(
            peer,
            event,
            Event::Registration {
                agent: registration,
            },
            None,
        )?;
    }
    Ok(())
}
