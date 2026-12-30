use super::*;
use gent_protocol::secret_handoff::{EntryAction, EntryState, Ready, Step, Transfer};

fn entry(action: EntryAction) -> OwnerOp {
    OwnerOp::SecretEntry {
        action: Box::new(action),
    }
}

struct Trial {
    card: String,
    message: String,
    sent: OwnerOp,
}

fn submit(p: &mut Pair, node: usize, recipient: String) -> Result<Trial> {
    let request_id = Uuid::now_v7().to_string();
    let collector = p.agents[0].clone();
    let operation = |step| OwnerOp::SecretTransfer {
        transfer: Box::new(Transfer {
            request_id: request_id.clone(),
            purpose: "Synthetic receipt".into(),
            collector: collector.clone(),
            recipient: recipient.clone(),
            local_generation: 1,
            step,
        }),
    };
    let key = age::x25519::Identity::generate().to_public();
    let notice = p.owner(
        node,
        operation(Step::Prepare {
            public_key: key.to_string(),
        }),
    )?;
    p.pump();
    let ready: Ready = serde_json::from_value(p.owner(0, operation(Step::Inspect))?)?;
    let published = p.owner(
        0,
        entry(EntryAction::Publish {
            route: None,
            ready: ready.clone(),
            prompt: None,
        }),
    )?;
    let card = published["id"].as_str().unwrap().to_owned();
    assert!(
        p.owner(
            0,
            entry(EntryAction::State {
                chat: collector.clone(),
                request_id: request_id.clone(),
                state: EntryState::Installed,
            })
        )
        .is_err()
    );
    let result = p.owner(
        0,
        operation(Step::Send {
            expected: Box::new(ready),
            armor: age::encrypt_and_armor(&key, b"fixture")?,
        }),
    )?;
    // Same request ID, opposite direction. This ACK is never evidence.
    p.agent(
        0,
        AgentOp::Ack {
            message_id: notice["message_id"].as_str().unwrap().to_owned(),
        },
    )?;
    Ok(Trial {
        card,
        message: result["message_id"].as_str().unwrap().to_owned(),
        sent: entry(EntryAction::State {
            chat: collector,
            request_id,
            state: EntryState::Sent,
        }),
    })
}

#[tokio::test]
async fn late_receipt_follows_exact_card_without_changing_handling_or_reporting_installation()
-> Result<()> {
    let mut p = cluster().await?;
    let recipient = p.agents[1].clone();
    let trial = submit(&mut p, 1, recipient)?;
    p.owner(0, trial.sent)?;
    p.pump();
    let initial = list(&mut p, 1)?[0].take();
    assert_eq!(initial["secret_entry"]["receipt"], "waiting");
    assert_eq!(initial["id"], trial.card);
    owner(
        &mut p,
        1,
        Action::Handle {
            message_id: trial.card,
            handled: false,
        },
    )?;
    p.pump();
    // Elapse the entry window on the viewing replica only.
    let old: i64 = p.stores[1]
        .db
        .query_row("SELECT floor FROM request_clock", [], |r| r.get(0))?;
    p.stores[1]
        .db
        .execute("UPDATE request_clock SET floor=floor+310", [])?;
    assert_eq!(
        list(&mut p, 1)?[0]["secret_entry"]["receipt"],
        "unconfirmed"
    );
    p.stores[1]
        .db
        .execute("UPDATE request_clock SET floor=?1", [old])?;

    p.reopen(0);
    let ack = AgentOp::Ack {
        message_id: trial.message,
    };
    p.agent(1, ack.clone())?;
    p.pump();
    p.agent(1, ack)?;
    p.pump();
    for i in 0..2 {
        let items = list(&mut p, i)?;
        assert_eq!(items.as_array().unwrap().len(), 1);
        let item = &items[0];
        assert_eq!(item["secret_entry"]["state"], "sent");
        assert_eq!(item["secret_entry"]["receipt"], "acknowledged");
        assert!(
            item["text"]
                .as_str()
                .unwrap()
                .contains("Message acknowledged")
        );
        assert!(!item.to_string().contains("AGE ENCRYPTED"));
        assert_eq!(item["handled"], false);
        assert_eq!(item["notify"], false);
        if i == 1 {
            assert_eq!(item["seq"], initial["seq"]);
        }
        let proofs: usize = p.stores[i].db.query_row(
            "SELECT count(*) FROM human_items WHERE receipt IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(proofs, 1);
    }
    // A modified signature cannot certify the card.
    p.stores[1].db.execute("UPDATE human_items SET receipt=json_set(receipt,'$.signature',json('[]')) WHERE receipt IS NOT NULL", [])?;
    assert_eq!(list(&mut p, 1)?[0]["secret_entry"]["receipt"], "waiting");
    Ok(())
}

#[tokio::test]
async fn early_local_ack_and_retained_history_reconcile_across_upgrade() -> Result<()> {
    let mut p = cluster().await?;
    let credential = config::secret();
    let local = p.stores[0].execute(Request::Agent {
        credential: credential.clone(),
        action: AgentOp::Register {
            name: "receiver".into(),
            provider: "test".into(),
        },
    })?["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let trial = submit(&mut p, 0, local)?;
    for store in &p.stores {
        store.db.execute("UPDATE wire_peers SET version=28", [])?;
    }
    p.stores[0].execute(Request::Agent {
        credential,
        action: AgentOp::Ack {
            message_id: trial.message,
        },
    })?;
    p.owner(0, trial.sent)?;
    p.pump();
    assert_eq!(
        list(&mut p, 0)?[0]["secret_entry"]["receipt"],
        "acknowledged"
    );
    assert_eq!(list(&mut p, 1)?[0]["secret_entry"]["receipt"], "waiting");
    // Simulate a pre-upgrade collector with the original card and message.
    p.stores[0]
        .db
        .execute("DELETE FROM human_items WHERE receipt IS NOT NULL", [])?;
    p.reopen(0);
    p.stores[0].presence_tick()?;
    assert_eq!(
        list(&mut p, 0)?[0]["secret_entry"]["receipt"],
        "acknowledged"
    );
    // Force the old projection cursor past the proof before renegotiation.
    owner(
        &mut p,
        0,
        Action::Unread {
            message_id: trial.card,
        },
    )?;
    p.pump();
    assert_eq!(list(&mut p, 1)?[0]["read"], false);
    assert_eq!(list(&mut p, 1)?[0]["secret_entry"]["receipt"], "waiting");
    renew(&mut p)?;
    assert_eq!(
        list(&mut p, 1)?[0]["secret_entry"]["receipt"],
        "acknowledged"
    );
    Ok(())
}

#[tokio::test]
async fn authenticated_delivery_refusal_is_distinct_from_silence() -> Result<()> {
    let mut p = cluster().await?;
    let recipient = p.agents[1].clone();
    let trial = submit(&mut p, 1, recipient)?;
    p.owner(0, trial.sent)?;
    let store = &p.stores[0];
    let tx = store.db.unchecked_transaction()?;
    let mut session = store.network_session(&tx, store.identity.state(&tx)?);
    session.import_event(
        p.stores[1].identity.node.id(),
        Event::Receipt {
            message_id: trial.message,
            delivered: false,
        },
    )?;
    tx.commit()?;
    p.pump();
    for i in 0..2 {
        let row = list(&mut p, i)?[0].take();
        assert_eq!(row["secret_entry"]["receipt"], "declined");
        assert!(row["text"].as_str().unwrap().contains("Delivery declined"));
    }
    Ok(())
}
