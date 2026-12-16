use super::*;
use gent_protocol::file_objects::{CHUNK_BYTES, IncomingFile};
use uuid::Uuid;

struct Fixture {
    store: Store,
    keys: [String; 3],
    _home: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("node");
        let config = config::initialize(&path, "file-status")?;
        crate::entitlements::grant_test(&path, &config);
        let mut fixture = Self {
            store: Store::open(&path)?,
            keys: std::array::from_fn(|_| config::secret()),
            _home: home,
        };
        for i in 0..3 {
            fixture.call(
                i,
                AgentOp::Register {
                    name: format!("chat-{i}"),
                    provider: "test".into(),
                },
            )?;
        }
        Ok(fixture)
    }

    fn call(&mut self, chat: usize, action: AgentOp) -> Result<Value> {
        self.store.execute(Request::Agent {
            credential: self.keys[chat].clone(),
            action,
        })
    }

    fn import(&mut self, name: &str, size: usize) -> Result<String> {
        let imported = self.call(
            0,
            AgentOp::FileReceiveData {
                file: IncomingFile {
                    request_id: Uuid::now_v7().to_string(),
                    source_id: "a".repeat(64),
                    name: name.into(),
                    media_type: "application/octet-stream".into(),
                },
                bytes: Zeroizing::new(vec![42; size]),
            },
        )?;
        Ok(imported["file"]["id"].as_str().unwrap().into())
    }

    fn send(&mut self, file_ids: Vec<String>) -> Result<Message> {
        let recipient = self.call(1, AgentOp::Identity)?;
        let sent = self.call(
            0,
            AgentOp::Send {
                recipient: recipient["agent"]["id"].as_str().unwrap().into(),
                request_id: Uuid::now_v7().to_string(),
                text: "fixture".into(),
                files: vec![],
                file_ids,
            },
        )?;
        let inbox = self.call(
            1,
            AgentOp::InboxMessageWithHints {
                message_id: serde_json::from_value(sent["message_id"].clone())?,
            },
        )?;
        Ok(serde_json::from_value(inbox["messages"][0].clone())?)
    }
}

fn message_status(message: &Message) -> AgentOp {
    AgentOp::MessageStatus {
        message_id: message.id.clone(),
    }
}

fn file_status(message: &Message) -> AgentOp {
    AgentOp::FileStatus {
        file_id: message.attachments[0].id.clone(),
    }
}

#[test]
fn only_the_sender_gets_inbox_ids_in_message_status() -> Result<()> {
    let mut f = Fixture::new()?;
    let sources = vec![f.import("first.bin", 0)?, f.import("second.bin", 5)?];
    let message = f.send(sources.clone())?;
    let queued = f.call(0, message_status(&message))?;
    assert_eq!(queued["state"], "queued");
    assert_eq!(queued["recipient_acknowledged"], false);
    assert_eq!(queued["attachments"].as_array().unwrap().len(), 2);
    for (i, file) in message.attachments.iter().enumerate() {
        assert_ne!(file.id, sources[i]);
        let mut expected = json!(file);
        expected["local_verified"] = json!(true);
        expected["chunks_present"] = json!(1);
        expected["chunks_total"] = json!(1);
        expected["relay_chunks_uploaded"] = Value::Null;
        expected["recipient_verification"] = json!("unknown");
        assert_eq!(queued["attachments"][i], expected);
    }
    assert!(
        f.call(1, message_status(&message))?
            .get("attachments")
            .is_none()
    );
    assert!(f.call(2, message_status(&message)).is_err());
    assert_eq!(
        f.call(2, file_status(&message)).unwrap_err().to_string(),
        FILE_UNAVAILABLE
    );
    f.call(
        1,
        AgentOp::Ack {
            message_id: message.id.clone(),
        },
    )?;
    let delivered = f.call(0, message_status(&message))?;
    assert_eq!(delivered["state"], "delivered");
    assert_eq!(delivered["recipient_acknowledged"], true);
    assert_eq!(delivered["attachments"], queued["attachments"]);

    // Losing a local object must not break status or expose its stale descriptor.
    f.store.db.execute(
        "DELETE FROM file_objects WHERE id=?1",
        [&message.attachments[0].id],
    )?;
    let remaining = f.call(0, message_status(&message))?;
    assert_eq!(remaining["attachments"], json!([queued["attachments"][1]]));

    let text = f.send(vec![])?;
    let plain = f.call(0, message_status(&text))?;
    assert!(plain.get("attachments").is_none());
    assert_eq!(plain["detail"], queued["detail"]);
    f.call(
        1,
        AgentOp::Ack {
            message_id: text.id.clone(),
        },
    )?;
    assert_eq!(
        f.call(0, message_status(&text))?,
        json!({"message_id":text.id, "state":"delivered", "recipient_acknowledged":true})
    );
    Ok(())
}

#[test]
fn relay_progress_and_ack_never_prove_recipient_verification() -> Result<()> {
    let mut f = Fixture::new()?;
    let source = f.import("two.bin", CHUNK_BYTES + 1)?;
    let message = f.send(vec![source])?;
    let id = &message.attachments[0].id;
    // Give the fixture recipient a distinct enrolled transport host. Exercise
    // the real upload snapshot bookkeeping without starting a transport.
    let peer = gent_crypto::NodeIdentity::generate()?;
    let state = f.store.identity.state(&f.store.db)?;
    let request =
        peer.request_enrollment(state.anchor(), state.checkpoint(), "peer", now() as u64)?;
    let update = state.enroll(
        &*f.store.identity.signing_owner(&f.store.db)?,
        &request,
        request.fingerprint()?,
        now() as u64,
    )?;
    let tx = f.store.db.transaction()?;
    f.store.identity.apply(&tx, update)?;
    tx.execute(
        "UPDATE agents SET node_id=?1 WHERE id=?2",
        params![peer.id(), message.recipient],
    )?;
    tx.commit()?;

    for uploaded in [vec![], vec![1], vec![0, 1]] {
        f.store.file_uploaded(id, &uploaded)?;
        let status = f.call(0, message_status(&message))?;
        assert_eq!(status["recipient_acknowledged"], false);
        let file = &status["attachments"][0];
        assert_eq!(file["chunks_total"], 2);
        assert_eq!(file["chunks_present"], 2);
        assert_eq!(file["local_verified"], true);
        assert_eq!(file["relay_chunks_uploaded"], uploaded.len());
        assert_eq!(file["recipient_verification"], "unknown");
    }
    f.store.db.execute(
        "UPDATE messages SET acknowledged=1 WHERE id=?1",
        [&message.id],
    )?;
    let status = f.call(0, message_status(&message))?;
    assert_eq!(status["state"], "delivered");
    assert_eq!(
        status["attachments"][0]["recipient_verification"],
        "unknown"
    );
    Ok(())
}

#[test]
fn recipient_sees_local_progress_until_whole_file_verification() -> Result<()> {
    let mut f = Fixture::new()?;
    let source = f.import("two.bin", CHUNK_BYTES + 1)?;
    let message = f.send(vec![source])?;
    let id = &message.attachments[0].id;
    // Recreate a recipient that has just received the grant, then replay
    // the saved ciphertext through the normal chunk and digest checks.
    let chunks = f.store.file_transaction(|s| {
        let objects = s.objects()?;
        let chunks = [objects.upload_chunk(id, 0)?, objects.upload_chunk(id, 1)?];
        s.db.execute("UPDATE file_objects SET complete=0 WHERE id=?1", [id])?;
        s.db.execute("DELETE FROM file_chunks WHERE object_id=?1", [id])?;
        Ok(chunks)
    })?;
    for present in 0..=2 {
        if present > 0 {
            let i = present - 1;
            f.store
                .file_transaction(|s| s.objects()?.accept_chunk(id, i as u32, &chunks[i]))?;
        }
        let status = f.call(1, file_status(&message))?;
        assert_eq!(status["file"], json!(message.attachments[0]));
        assert_eq!(status["state"], "pending");
        assert_eq!(status["local_verified"], false);
        assert_eq!(
            status["byte_location"],
            if present == 0 {
                "none_local"
            } else {
                "local_daemon"
            }
        );
        assert_eq!(status["chunks_present"], present);
        assert_eq!(status["chunks_total"], 2);
        assert_eq!(status["chunks_missing"], 2 - present);
        assert_eq!(status["expires_at"], message.expires_at);
        assert!(
            status["detail"]
                .as_str()
                .unwrap()
                .contains("gent_file_status")
        );
        assert!(status.get("relay_chunks_uploaded").is_none());
    }
    f.store.file_transaction(|s| s.objects()?.finish(id))?;
    let ready = f.call(1, file_status(&message))?;
    assert_eq!(ready["state"], "ready");
    assert_eq!(ready["local_verified"], true);
    assert_eq!(ready["chunks_missing"], 0);
    assert_eq!(ready["byte_location"], "local_daemon");
    Ok(())
}

#[test]
fn unavailable_messages_withhold_even_known_file_ids() -> Result<()> {
    for (sql, state) in [
        (
            "INSERT INTO restore_uncertain_messages SELECT id FROM messages",
            "indeterminate",
        ),
        (
            "UPDATE messages SET acknowledged=1;
          INSERT INTO restore_uncertain_messages SELECT id FROM messages",
            "delivered",
        ),
        (
            "INSERT INTO network_rejections SELECT id FROM messages",
            "revoked",
        ),
        (
            "UPDATE agents SET revoked=1 WHERE id IN (SELECT recipient FROM messages)",
            "revoked",
        ),
        (
            "UPDATE messages SET payload=json_set(payload,'$.expires_at',1)",
            "expired",
        ),
    ] {
        let mut f = Fixture::new()?;
        let source = f.import("private.bin", 5)?;
        let message = f.send(vec![source])?;
        f.store.db.execute_batch(sql)?;
        let status = f.call(0, message_status(&message))?;
        assert_eq!(status["state"], state);
        assert!(status.get("attachments").is_none());
        assert_eq!(
            f.call(0, file_status(&message)).unwrap_err().to_string(),
            FILE_UNAVAILABLE
        );
    }
    Ok(())
}
