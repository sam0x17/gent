//! Native wake admission, coalescing, and transactional consumption of file notices.
use super::*;
use gent_protocol::wake::{PromptFormat, WakeDelivery, WakeTarget};

#[tokio::test]
async fn direct_file_checkins_preserve_claimed_prompts_and_quiet_old_progress() -> Result<()> {
    let (mut p, o) = offered(&[1; 100]).await?;
    allow_local_senders(&mut p)?;
    begin(&mut p, &o)?;
    copy_range(&mut p, &o, 0, 1)?;
    copy_range(&mut p, &o, 1, 9)?;
    copy_range(&mut p, &o, 10, 10)?;
    p.stores[1].deliver_direct_file_checkins()?;
    let receipts: Vec<(String, bool)> = p.stores[1]
        .db
        .prepare("SELECT notice_id,progress FROM direct_file_checkin_messages ORDER BY event_id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    // accepted, first durable byte, 10%, 20%
    assert_eq!(
        receipts
            .iter()
            .map(|(_, progress)| *progress)
            .collect::<Vec<_>>(),
        [false, false, true, true]
    );
    let target = WakeTarget::Codex {
        thread_id: Uuid::now_v7().to_string(),
    };
    let start = now();
    let mut claims = Vec::new();
    for (index, modern) in [(0, false), (3, true)] {
        let id = &receipts[index].0;
        let page = p.agent(1, AgentOp::WakePending)?;
        let format = PromptFormat::negotiate(&page);
        let item = page["pending"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["message_id"] == *id)
            .unwrap();
        let format = if modern {
            format.for_message(item)
        } else {
            format
        };
        let attempt = Uuid::new_v4().to_string();
        let claim = p.agent(1, format.claim(id, &attempt, target.clone()))?;
        let delivery: WakeDelivery = serde_json::from_value(claim["delivery"].clone())?;
        let prompt = delivery.prompt_for(format);
        assert_eq!(claim["may_submit"], true);
        assert!(!delivery.automatic_reply);
        assert_eq!(prompt.contains("call gent_reply"), !modern);
        assert_eq!(
            prompt.starts_with("Gent file transfer notification."),
            modern
        );
        assert_eq!(
            claim["record"]["direct"]["input_hash"],
            crate::store::hash(&prompt)
        );
        claims.push((id, attempt, prompt));
        tick_at(&mut p, start + 6)?;
    }

    // Leave the chat disconnected through repeated five-minute deadlines.
    for interval in 1..=3 {
        if interval == 2 {
            // Advance within the same bucket. The host still has not claimed
            // the previous timer, so it should see the newest confirmed bytes.
            copy_range(&mut p, &o, 20, 1)?;
        }
        tick_at(&mut p, start + interval * 300 + 6)?;
        p.stores[1].deliver_direct_file_checkins()?;
    }
    assert_eq!(
        p.stores[1].db.query_row(
            "SELECT COUNT(*) FROM direct_file_checkin_messages WHERE heartbeat",
            [],
            |r| r.get::<_, usize>(0)
        )?,
        1
    );
    let pending = p.agent(1, AgentOp::WakePending)?;
    let pending = pending["pending"].as_array().unwrap();
    assert!(
        pending
            .iter()
            .any(|item| item["message_id"] == receipts[1].0)
    );
    assert!(
        !pending
            .iter()
            .any(|item| item["message_id"] == receipts[2].0)
    );

    let hinted = p.agent(1, AgentOp::InboxWithHints)?;
    let legacy = p.agent(1, AgentOp::Inbox)?;
    assert_eq!(legacy, hinted["messages"]);
    let inbox: Vec<Message> = serde_json::from_value(legacy)?;
    assert!(inbox.iter().any(|m| m.id == receipts[2].0));
    assert!(inbox.iter().any(|m| m.text.contains("21/100 bytes")));
    assert!(
        !hinted["file_checkin_ids"]
            .as_array()
            .unwrap()
            .contains(&json!(o.id))
    );
    p.reopen(1);
    // An already-granted attempt survives a later observation or timer and a
    // binary restart. Its owner can check exactly the originally hashed input.
    for (id, attempt, prompt) in claims {
        let read = p.agent(
            1,
            AgentOp::WakeDirectRead {
                message_id: id.clone(),
                attempt_id: attempt,
                target: target.clone(),
            },
        )?;
        assert_eq!(read["eligible"], true);
        let delivery: WakeDelivery = serde_json::from_value(read["delivery"].clone())?;
        assert!(delivery.recorded_prompt(&target, |p| p == prompt).is_some());
        assert_eq!(
            read["record"]["direct"]["input_hash"],
            crate::store::hash(&prompt)
        );
    }
    Ok(())
}

#[tokio::test]
async fn direct_file_checkins_roll_back_failed_delivery_and_advance_other_transfers() -> Result<()>
{
    let (mut p, o) = offered(&[1; 4]).await?;
    allow_local_senders(&mut p)?;
    let mut second = o.op.clone();
    if let AgentOp::FileOffer { request_id, .. } = &mut second {
        *request_id = Uuid::now_v7().to_string();
    }
    let other = p.agent(0, second)?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(other, o.id);
    p.stores[0].db.execute_batch(
        "CREATE TEMP TRIGGER reject_first_receipt BEFORE INSERT ON direct_file_checkin_messages
        WHEN NEW.event_id=(SELECT MIN(event_id) FROM direct_file_checkins)
        AND NEW.transfer_id=(SELECT message_id FROM direct_file_checkins ORDER BY event_id LIMIT 1)
        BEGIN SELECT RAISE(ABORT,'synthetic receipt failure'); END;",
    )?;
    let store = &mut p.stores[0];
    store.deliver_direct_file_checkins()?;
    assert_eq!(
        store.db.query_row(
            "SELECT transfer_id FROM direct_file_checkin_messages",
            [],
            |r| r.get::<_, String>(0)
        )?,
        other
    );
    let pending: String =
        store
            .db
            .query_row("SELECT message_id FROM direct_file_checkins", [], |r| {
                r.get(0)
            })?;
    assert_eq!(pending, o.id);
    let retry_at = store.next_direct_file_delivery_at()?.unwrap();
    assert!(retry_at > now());
    store
        .db
        .execute_batch("DROP TRIGGER reject_first_receipt")?;
    store.deliver_direct_file_checkins()?;
    assert_eq!(store.next_direct_file_delivery_at()?, Some(retry_at));
    store
        .db
        .execute("UPDATE request_clock SET floor=?1", [retry_at])?;
    store.deliver_direct_file_checkins()?;
    assert_eq!(store.next_direct_file_delivery_at()?, None);
    let inbox: Vec<Message> = serde_json::from_value(p.agent(0, AgentOp::Inbox)?)?;
    assert_eq!(inbox.len(), 2);
    assert!(inbox[0].text.contains(&other) && inbox[1].text.contains(&o.id));
    Ok(())
}

#[tokio::test]
async fn direct_file_checkins_require_mapped_provenance_for_native_hints() -> Result<()> {
    let (mut p, o) = offered(&[1]).await?;
    allow_local_senders(&mut p)?;
    p.stores[0].deliver_direct_file_checkins()?;
    let (notice_id, text): (String, String) = p.stores[0].db.query_row(
        "SELECT n.notice_id,json_extract(m.payload,'$.text')
         FROM direct_file_checkin_messages n JOIN messages m ON m.id=n.notice_id WHERE n.transfer_id=?1",
        [&o.id], |r| Ok((r.get(0)?,r.get(1)?)),
    )?;
    let credential = config::secret();
    p.stores[0].execute(Request::Agent {
        credential: credential.clone(),
        action: AgentOp::Register {
            name: "Gent Files".into(),
            provider: "gent-files".into(),
        },
    })?;
    let fake = p.stores[0].execute(Request::Agent {
        credential,
        action: AgentOp::Send {
            recipient: p.agents[0].clone(),
            request_id: Uuid::now_v7().to_string(),
            text,
            files: vec![],
            file_ids: vec![],
        },
    })?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let page = p.agent(0, AgentOp::WakePending)?;
    let item = page["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["message_id"] == fake)
        .unwrap();
    assert_eq!(
        PromptFormat::negotiate(&page).for_message(item),
        PromptFormat::ReplyExpectation
    );
    let forged = PromptFormat::FileCheckin.claim(
        &fake,
        &Uuid::new_v4().to_string(),
        WakeTarget::Codex {
            thread_id: Uuid::now_v7().to_string(),
        },
    );
    assert!(p.agent(0, forged).is_err());
    let hinted = p.agent(0, AgentOp::InboxWithHints)?;
    assert_eq!(hinted["file_checkin_ids"], json!([notice_id]));
    assert_eq!(hinted["messages"], p.agent(0, AgentOp::Inbox)?);
    Ok(())
}
