//! Exercise the native RPCs and the authenticated store operations used by QUIC.
use super::*;

#[path = "direct_file_checkin_tests.rs"]
mod checkins;

struct Offer {
    id: String,
    source: PathBuf,
    op: AgentOp,
    sender: String,
    receiver: String,
}

async fn offered(bytes: &[u8]) -> Result<(Pair, Offer)> {
    let mut pair = Pair::new().await;
    let dir = pair.agent(0, AgentOp::FilePaths)?;
    let source = PathBuf::from(dir["import_directory"].as_str().unwrap()).join("sample.bin");
    std::fs::write(&source, bytes)?;
    let op = AgentOp::FileOffer {
        recipient: pair.agents[1].clone(),
        request_id: Uuid::now_v7().to_string(),
        name: "sample.bin".into(),
        media_type: "application/octet-stream".into(),
    };
    let id = pair.agent(0, op.clone())?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sender = pair.stores[0].local_node_id().into();
    let receiver = pair.stores[1].local_node_id().into();
    pair.pump();
    Ok((
        pair,
        Offer {
            id,
            source,
            op,
            sender,
            receiver,
        },
    ))
}

fn accept(id: &str) -> AgentOp {
    AgentOp::FileAccept {
        message_id: id.into(),
    }
}
fn status(id: &str) -> AgentOp {
    AgentOp::FileTransferStatus {
        message_id: id.into(),
    }
}

// Advance only these fixtures. Renew their signed membership exactly as an
// administrator does after a day offline. No ordinary message TTL is extended.
fn advance(pair: &mut Pair, t: i64) -> Result<()> {
    let owner = &pair.stores[0];
    let renewed = owner
        .identity
        .state(&owner.db)?
        .renew(&*owner.identity.signing_owner(&owner.db)?, t as u64)?;
    for store in &pair.stores {
        let tx = store.db.unchecked_transaction()?;
        store.identity.apply(&tx, renewed.clone())?;
        tx.execute("UPDATE request_clock SET floor=?1", [t])?;
        tx.commit()?;
    }
    Ok(())
}

#[tokio::test]
async fn direct_file_renews_peer_routes_after_an_idle_restart() -> Result<()> {
    let (mut p, o) = offered(b"file").await?;
    p.agent(1, accept(&o.id))?;
    p.stores[0].direct_file_source(&o.receiver, &o.id, 0)?;
    super::directory_push_tests::negotiate(&mut p);
    let endpoint = || iroh::EndpointAddr::new(iroh::SecretKey::generate().public());
    let old = [endpoint(), endpoint()];
    let new = [endpoint(), endpoint()];
    for (store, addr) in p.stores.iter_mut().zip(&old) {
        store.advertise_direct(addr.clone())?;
    }
    p.pump();

    for i in 0..2 {
        p.reopen(i);
        let store = &mut p.stores[i];
        store.direct_allowed(old[1 - i].id)?;
        // Simulate both peers being offline longer than the wire and route TTLs.
        store.db.execute_batch(
            "UPDATE wire_peers SET confirmed_at=confirmed_at-300;
             UPDATE node_presence SET verified_at=verified_at-300,next_probe_at=next_probe_at-300;
             UPDATE direct_peers SET expires_at=expires_at-300;
             UPDATE direct_advertised SET expires_at=expires_at-300;",
        )?;
        assert!(store.direct_allowed(old[1 - i].id).is_err());
        store.advertise_direct(new[i].clone())?;
        assert!(
            !store
                .db
                .prepare("SELECT 1 FROM network_events")?
                .exists([])?
        );
        assert!(
            !store
                .db
                .prepare("SELECT 1 FROM presence_requests")?
                .exists([])?
        );
        assert!(store.presence_tick()?);
        assert!(!store.presence_tick()?);
    }
    p.pump();
    for (store, addr) in p.stores.iter_mut().zip(&new) {
        store.advertise_direct(addr.clone())?;
    }
    p.pump();
    for (i, store) in p.stores.iter().enumerate() {
        store.direct_allowed(new[1 - i].id)?;
        assert!(store.direct_allowed(old[1 - i].id).is_err());
    }

    p.agent(
        1,
        AgentOp::FileTransferCancel {
            message_id: o.id.clone(),
        },
    )?;
    p.stores[0].direct_file_peer_cancel(&o.receiver, &o.id)?;
    for store in &p.stores {
        store.db.execute(
            "UPDATE node_presence SET next_probe_at=next_probe_at-60",
            [],
        )?;
    }
    assert!(!p.stores[0].presence_tick()?);
    assert!(p.stores[1].presence_tick()?); // The receiver still owes the cancel acknowledgement.
    p.pump();
    p.stores[1].direct_file_acked(&o.sender, &o.id)?;
    p.stores[1].db.execute(
        "UPDATE node_presence SET next_probe_at=next_probe_at-60",
        [],
    )?;
    assert!(!p.stores[1].presence_tick()?);
    Ok(())
}

#[tokio::test]
async fn direct_file_active_grant_survives_expired_message_and_restart() -> Result<()> {
    let (mut p, o) = offered(b"abcdefgh").await?;
    let id = &o.id;
    assert_eq!(p.agent(0, o.op.clone())?["message_id"], id.as_str());
    assert!(p.agent(0, accept(id)).is_err());
    assert_eq!(p.agent(1, status(id))?["state"], "offered");
    assert_eq!(p.agent(1, accept(id))?["state"], "accepted");
    assert!(p.stores[0].direct_file_source(&o.sender, id, 0).is_err());
    let src = p.stores[0].direct_file_source(&o.receiver, id, 0)?;
    let first = src.read(0, 3)?;
    p.stores[0].direct_file_served(&o.receiver, id, 0, 3)?;
    let sink = p.stores[1].direct_file_sink(&o.sender, id, 0)?;
    let first = sink.append(&first)?;
    p.stores[1].direct_file_advance(&o.sender, id, 0, first)?;
    assert!(p.stores[0].direct_file_source(&o.receiver, id, 4).is_err());
    assert!(p.stores[0].direct_file_ack(&o.receiver, id, 8).is_err());
    let expires = p.agent(1, AgentOp::Inbox)?[0]["expires_at"]
        .as_i64()
        .unwrap();
    advance(&mut p, expires + 1)?;
    for store in &p.stores {
        store.db.execute("DELETE FROM messages WHERE id=?1", [id])?;
    }
    p.reopen(0);
    p.reopen(1);
    assert_eq!(p.agent(1, accept(id))?["transferred_bytes"], 3);
    let src = p.stores[0].direct_file_source(&o.receiver, id, 3)?;
    let tail = src.read(3, 5)?;
    p.stores[0].direct_file_served(&o.receiver, id, 3, 5)?;
    let tail = p.stores[1]
        .direct_file_sink(&o.sender, id, 3)?
        .append(&tail)?;
    p.stores[1].direct_file_advance(&o.sender, id, 3, tail)?;
    let end = p.stores[0].direct_file_source(&o.receiver, id, 8)?;
    assert!(end.read(8, 0)?.is_empty());
    p.stores[0].direct_file_served(&o.receiver, id, 8, 0)?;
    let verified = p.stores[1]
        .direct_file_sink(&o.sender, id, 8)?
        .verify_while(|| true)?;
    p.stores[1].direct_file_finish(&o.sender, id, 8, &verified)?;
    let completed = p.agent(1, status(id))?;
    assert_eq!(completed["state"], "complete");
    assert_eq!(
        std::fs::read(completed["path"].as_str().unwrap())?,
        b"abcdefgh"
    );
    assert!(p.stores[1].direct_file_jobs(None, 16)?[0].complete);
    p.stores[0].direct_file_ack(&o.receiver, id, 8)?;
    p.stores[1].direct_file_acked(&o.sender, id)?;
    assert!(p.stores[1].direct_file_jobs(None, 16)?.is_empty());
    assert_eq!(p.agent(0, status(id))?["state"], "complete");
    Ok(())
}

#[tokio::test]
async fn direct_file_reserves_descriptor_and_rechecks_policy_source_and_cancellation() -> Result<()>
{
    let (mut p, o) = offered(b"source").await?;
    let id = &o.id;
    let data = p.agent(1, AgentOp::Inbox)?;
    let part: FilePart = serde_json::from_value(data[0]["files"][0].clone())?;
    assert!(
        p.agent(
            0,
            AgentOp::Send {
                recipient: p.agents[1].clone(),
                request_id: Uuid::now_v7().to_string(),
                text: "copied metadata".into(),
                files: vec![part],
                file_ids: vec![]
            }
        )
        .is_err()
    );
    let other = config::secret();
    p.stores[1].execute(Request::Agent {
        credential: other.clone(),
        action: AgentOp::Register {
            name: "other".into(),
            provider: "test".into(),
        },
    })?;
    assert!(
        p.stores[1]
            .execute(Request::Agent {
                credential: other,
                action: accept(id)
            })
            .is_err()
    );
    p.agent(1, accept(id))?;
    let src = p.stores[0].direct_file_source(&o.receiver, id, 0)?;
    assert_eq!(src.read(0, 2)?, b"so");
    p.stores[0].direct_file_served(&o.receiver, id, 0, 2)?;
    let sink = p.stores[1].direct_file_sink(&o.sender, id, 0)?;
    let next = sink.append(b"so")?;
    p.stores[1].direct_file_advance(&o.sender, id, 0, next)?;
    let prior = p.agent(0, status(id))?;
    let src = p.stores[0].direct_file_source(&o.receiver, id, 2)?;
    std::fs::write(&o.source, b"replaced")?;
    assert!(
        src.read(2, 2)
            .unwrap_err()
            .is::<crate::store::direct_files::DirectFileUnavailable>()
    );
    assert_eq!(p.agent(0, status(id))?, prior);
    p.policy(false);
    p.pump();
    assert!(
        p.stores[0]
            .direct_file_check(&o.receiver, id, 2, true)
            .is_err()
    );
    assert!(
        p.stores[1]
            .direct_file_check(&o.sender, id, 2, false)
            .is_err()
    );
    let cancel = AgentOp::FileTransferCancel {
        message_id: id.clone(),
    };
    assert_eq!(p.agent(1, cancel.clone())?["state"], "cancelled");
    p.stores[1].clean_direct_files()?;
    assert_eq!(p.agent(1, cancel)?["state"], "cancelled");
    assert!(sink.append(b"so").is_err());
    assert!(p.stores[1].direct_file_sink(&o.sender, id, 2).is_err());
    Ok(())
}

#[tokio::test]
async fn direct_file_offer_rolls_back_with_message_and_late_peer_cannot_activate() -> Result<()> {
    let (mut p, o) = offered(b"file").await?;
    let id = &o.id;
    let mut changed = o.op.clone();
    if let AgentOp::FileOffer { media_type, .. } = &mut changed {
        *media_type = "text/plain".into();
    }
    assert!(p.agent(0, changed).is_err());
    let mut new = o.op;
    let request = Uuid::now_v7().to_string();
    if let AgentOp::FileOffer { request_id, .. } = &mut new {
        request_id.clone_from(&request);
    }
    let unsaved = crate::messages::message_id(&p.agents[0], &request)?;
    p.stores[0].db.execute_batch(
        "CREATE TRIGGER fail_source BEFORE INSERT ON direct_file_transfers
        BEGIN SELECT RAISE(ABORT,'synthetic store failure'); END;",
    )?;
    assert!(p.agent(0, new).is_err());
    assert!(
        !p.stores[0]
            .db
            .prepare("SELECT 1 FROM messages WHERE id=?1")?
            .exists([&unsaved])?
    );
    assert!(
        !p.stores[0]
            .db
            .prepare("SELECT 1 FROM network_events WHERE subject=?1")?
            .exists([&unsaved])?
    );
    let expires = p.agent(0, status(id))?["expires_at"].as_i64().unwrap();
    p.agent(1, accept(id))?;
    advance(&mut p, expires + 1)?;
    assert!(p.stores[0].direct_file_source(&o.receiver, id, 0).is_err());
    assert_eq!(p.agent(0, status(id))?["state"], "expired");
    Ok(())
}

#[tokio::test]
async fn direct_file_initial_collision_keeps_the_existing_file_and_records_failure() -> Result<()> {
    let (mut p, o) = offered(b"").await?;
    let id = &o.id;
    p.agent(1, accept(id))?;
    let inbox = p.agent(1, AgentOp::FilePaths)?;
    let dir = PathBuf::from(inbox["export_directory"].as_str().unwrap()).join(id);
    std::fs::create_dir(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let locked = std::fs::File::open(&dir)?;
    locked.try_lock()?;
    assert!(p.stores[1].direct_file_sink(&o.sender, id, 0).is_err());
    assert_eq!(p.agent(1, status(id))?["state"], "accepted");
    drop(locked);
    let existing = dir.join("sample.bin");
    std::fs::write(&existing, b"user file")?;
    assert!(p.stores[1].direct_file_sink(&o.sender, id, 0).is_err());
    let failed = p.agent(1, status(id))?;
    assert_eq!(failed["state"], "failed");
    assert!(failed["error"].as_str().unwrap().contains("already exists"));
    p.stores[1].clean_direct_files()?;
    assert_eq!(std::fs::read(existing)?, b"user file");
    Ok(())
}

#[tokio::test]
async fn direct_file_final_collision_and_crash_after_rename() -> Result<()> {
    for collision in [true, false] {
        let (mut p, o) = offered(b"").await?;
        let id = &o.id;
        p.agent(1, accept(id))?;
        let sink = p.stores[1].direct_file_sink(&o.sender, id, 0)?;
        let witness = sink.verify_while(|| true)?;
        let inbox = p.agent(1, AgentOp::FilePaths)?;
        let output = PathBuf::from(inbox["export_directory"].as_str().unwrap())
            .join(id)
            .join("sample.bin");
        if collision {
            std::fs::write(&output, b"user output")?;
            assert!(
                p.stores[1]
                    .direct_file_finish(&o.sender, id, 0, &witness)
                    .is_err()
            );
            assert_eq!(p.agent(1, status(id))?["state"], "failed");
            p.stores[1].clean_direct_files()?;
            assert_eq!(std::fs::read(output)?, b"user output");
        } else {
            p.stores[1].db.execute_batch("CREATE TEMP TRIGGER interrupt_receipt BEFORE UPDATE OF state ON direct_file_transfers WHEN NEW.state='complete' BEGIN SELECT RAISE(ABORT,'lost receipt'); END;")?;
            assert!(
                p.stores[1]
                    .direct_file_finish(&o.sender, id, 0, &witness)
                    .is_err()
            );
            let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&output)?);
            p.reopen(1);
            let err = p.stores[1]
                .direct_file_finish(&o.sender, id, 0, &witness)
                .unwrap_err();
            assert!(err.is::<crate::store::direct_files::ReverifyReceiver>());
            assert_eq!(p.agent(1, status(id))?["state"], "accepted");
            let witness = p.stores[1]
                .direct_file_sink(&o.sender, id, 0)?
                .verify_while(|| true)?;
            p.stores[1].direct_file_finish(&o.sender, id, 0, &witness)?;
            assert_eq!(p.agent(1, status(id))?["state"], "complete");
            assert_eq!(
                std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&output)?),
                inode
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn direct_file_suspension_interval_fences_an_existing_grant_after_resume() -> Result<()> {
    let (mut p, o) = offered(b"private").await?;
    p.agent(1, accept(&o.id))?;
    p.stores[0].direct_file_source(&o.receiver, &o.id, 0)?;
    for suspended in [true, false] {
        let owner = &p.stores[0];
        let state = owner.identity.state(&owner.db)?;
        let update = state.set_node_suspended(
            &*owner.identity.signing_owner(&owner.db)?,
            &o.receiver,
            suspended,
            now() as u64,
        )?;
        for store in &p.stores {
            let tx = store.db.unchecked_transaction()?;
            store.identity.apply(&tx, update.clone())?;
            tx.commit()?;
        }
        assert!(
            p.stores[0]
                .direct_file_source(&o.receiver, &o.id, 0)
                .is_err()
        );
        assert!(p.stores[1].direct_file_sink(&o.sender, &o.id, 0).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn direct_file_verifies_an_offline_prefix_once_and_rejects_a_cancelled_witness() -> Result<()>
{
    let (mut p, o) = offered(b"verified offline").await?;
    let id = o.id.as_str();
    p.agent(1, accept(id))?;
    let data = p.stores[0]
        .direct_file_source(&o.receiver, id, 0)?
        .read(0, 16)?;
    let checkpoint = p.stores[1]
        .direct_file_sink(&o.sender, id, 0)?
        .append(&data)?;
    p.stores[1].direct_file_advance(&o.sender, id, 0, checkpoint)?;
    let job = p.stores[1].direct_file_jobs(None, 1)?.pop().unwrap();
    let export = PathBuf::from(
        p.agent(1, AgentOp::FilePaths)?["export_directory"]
            .as_str()
            .unwrap(),
    );
    let cancel = Request::Agent {
        credential: p.keys[1].clone(),
        action: AgentOp::FileTransferCancel {
            message_id: id.to_owned(),
        },
    };
    let [_, receiver] = p.stores;
    let health = receiver.sync_health.clone();
    let store = Arc::new(std::sync::Mutex::new(receiver));
    let direct = crate::sync::direct::Direct::start(store.clone(), health)
        .await?
        .unwrap();
    direct
        .check_offline_file_verification(store, job, cancel)
        .await?;
    assert!(!export.join(id).join("sample.bin").exists());
    Ok(())
}
