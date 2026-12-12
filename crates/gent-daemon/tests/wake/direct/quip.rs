use super::*;
use gent_protocol::wake::WakeDelivery;
use serde_json::json;

fn recipients(f: &mut Fixture) -> Value {
    ok(f.owner(OwnerOp::WakePendingAgents {
        after: None,
        include_submitted_replies: false,
    }))
}

fn quip_relay(f: &mut Fixture) -> Direct {
    Direct {
        target: WakeTarget::Quip {
            session_id: Uuid::new_v4().to_string(),
        },
        ..relay(f, vec![])
    }
}

#[test]
fn quip_inbox_wake_preserves_the_original_text_files_and_claim_after_restart() {
    use gent_protocol::wake::PromptFormat;
    use sha2::{Digest, Sha256};

    for body in ["é".repeat(MAX_TEXT_BYTES / 2), "first\0last".into()] {
        let mut f = Fixture::new();
        let other = f.send();
        let sent = ok(f.agent(
            0,
            AgentOp::RequestReply {
                recipient: f.agents[1].clone(),
                request_id: Uuid::now_v7().to_string(),
                text: body.clone(),
                files: vec![FilePart {
                    name: "note.txt".into(),
                    media_type: "text/plain".into(),
                    data_base64: "aGk=".into(),
                }],
                file_ids: vec![],
            },
        ));
        let id = sent["message_id"].as_str().unwrap();
        let session = WakeTarget::Quip {
            session_id: Uuid::new_v4().to_string(),
        };
        let attempt = Uuid::new_v4().to_string();
        let format = PromptFormat::ReplyExpectation;
        let claim = ok(f.agent(1, format.claim(id, &attempt, session.clone())));
        let mail: WakeDelivery = serde_json::from_value(claim["delivery"].clone()).unwrap();
        let input = mail.host_prompt(&session, format);
        assert!(input.contains(&format!("gent_inbox with message_id {id}")));
        assert!(input.contains(&f.agents[0]) && !input.contains(&body));
        assert_eq!(
            claim["record"]["direct"]["input_hash"],
            format!("{:x}", Sha256::digest(input.as_bytes()))
        );
        assert_eq!(
            mail.recorded_prompt(&session, |p| p == input).unwrap().1,
            input
        );
        assert!(
            mail.recorded_prompt(&session, |p| p == mail.prompt())
                .is_none()
        );
        f.store = Store::open(f.home.path()).unwrap();
        assert_eq!(
            ok(f.agent(
                1,
                AgentOp::WakeDirectRead {
                    message_id: id.into(),
                    attempt_id: attempt,
                    target: session,
                }
            ))["eligible"],
            true
        );
        let select = AgentOp::InboxMessageWithHints {
            message_id: id.parse().unwrap(),
        };
        assert_eq!(ok(f.agent(2, select.clone()))["messages"], json!([]));
        let inbox = ok(f.agent(1, select.clone()));
        let entries = inbox["messages"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["id"], id);
        assert_eq!(entries[0]["text"], body);
        assert_eq!(entries[0]["relay"]["kind"], "request");
        assert_eq!(entries[0]["files"][0]["data_base64"], "aGk=");
        assert_eq!(
            ok(f.agent(1, AgentOp::WakePending))["pending"][0]["message_id"],
            other
        );
        ok(f.agent(
            1,
            AgentOp::Ack {
                message_id: id.into(),
            },
        ));
        assert_eq!(ok(f.agent(1, select))["messages"], json!([]));
    }
}

#[test]
fn quip_recovers_only_the_owned_session_attempt_and_original_payload() {
    let mut f = Fixture::new();
    let mut d = relay(&mut f, vec![]);
    let session = Uuid::new_v4().to_string();
    d.target = WakeTarget::Quip {
        session_id: session.clone(),
    };
    let fresh = recipients(&mut f);
    assert!(error(f.agent(2, d.claim())).contains("unavailable"));
    let first = ok(f.agent(
        1,
        gent_protocol::wake::PromptFormat::Legacy.claim(&d.message, &d.attempt, d.target.clone()),
    ));
    assert_eq!(first["may_submit"], true);
    assert_eq!(first["explicit_reply_prompt"], true);
    assert_eq!(
        first["record"]["target"],
        json!({"host":"quip","session_id":session})
    );
    assert_eq!(first["record"]["state"], "uncertain");
    let delivery: WakeDelivery = serde_json::from_value(first["delivery"].clone()).unwrap();
    assert!(!delivery.automatic_reply);
    assert!(delivery.prompt().contains(&format!(
        "Call gent_relay_respond with turn_id {}",
        d.message
    )));

    // The MCP process and its claim response are gone. Discovery and recovery
    // use the journal without issuing another submission grant.
    f.store = Store::open(f.home.path()).unwrap();
    let page = recipients(&mut f);
    assert_eq!(page["agents"], json!([f.agents[1]]));
    assert!(fresh["binding_tags"][&f.agents[1]].is_string());
    assert_eq!(page["binding_tags"], fresh["binding_tags"]);
    let next = ok(f.owner(OwnerOp::WakePendingAgents {
        after: Some(f.agents[1].clone()),
        include_submitted_replies: false,
    }));
    assert_eq!(next["agents"], json!([]));
    assert!(!page.to_string().contains(&d.message));
    assert!(
        ok(f.agent(1, AgentOp::WakePending))["pending"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(ok(f.agent(2, d.pending()))["pending"], json!([]));
    assert!(error(f.agent(2, d.read())).contains("unavailable"));
    let target = d.target.clone();
    for wrong in [
        WakeTarget::ClaudeCode {
            session_id: session,
        },
        WakeTarget::Quip {
            session_id: Uuid::new_v4().to_string(),
        },
    ] {
        d.target = wrong;
        assert_eq!(ok(f.agent(1, d.pending()))["pending"], json!([]));
        assert!(error(f.agent(1, d.read())).contains("unavailable"));
        assert!(error(f.agent(1, d.claim())).contains("already claimed"));
    }
    d.target = target;
    let pending = ok(f.agent(1, d.pending()));
    assert_eq!(
        pending["pending"],
        json!([{"record":first["record"],"automatic_reply":false}])
    );
    d.attempt = Uuid::new_v4().to_string();
    assert!(error(f.agent(1, d.read())).contains("unavailable"));
    assert!(error(f.agent(1, d.claim())).contains("already claimed"));
    d.attempt = pending["pending"][0]["record"]["attempt_id"]
        .as_str()
        .unwrap()
        .into();
    let read = ok(f.agent(1, d.read()));
    assert_eq!(read["eligible"], true);
    assert_eq!(read["record"], first["record"]);
    assert_eq!(read["delivery"], first["delivery"]);
    assert!(read.get("may_submit").is_none());
    assert_eq!(
        ok(f.agent(1, d.claim())),
        json!({"may_submit":false,"record":first["record"]})
    );
    assert_eq!(f.count(), 1);
}

#[test]
fn quip_submission_receipt_is_idempotent_and_intake_requires_separate_evidence() {
    let mut f = Fixture::new();
    let d = quip_relay(&mut f);
    let first = ok(f.agent(1, d.claim()));
    let report = AgentOp::WakeSubmitted {
        message_id: d.message.clone(),
        attempt_id: d.attempt.clone(),
        submission_id: d.message.clone(),
    };
    assert!(error(f.agent(2, report.clone())).contains("unavailable"));
    let submitted = ok(f.agent(1, report.clone()));
    assert_eq!(submitted["state"], "submitted");
    assert_eq!(submitted["submission_id"], d.message);
    assert_eq!(submitted["inbox_seen_at"], Value::Null);
    assert_eq!(ok(f.agent(1, report)), submitted);
    assert!(
        error(f.agent(1, Fixture::submitted(&d.message, &first)))
            .contains("submission does not match")
    );
    assert_eq!(recipients(&mut f)["agents"], json!([]));
    let read = ok(f.agent(1, d.read()));
    assert_eq!(read["eligible"], false);
    assert!(read.get("delivery").is_none());
    assert_eq!(
        ok(f.agent(1, AgentOp::Identity))["inbox_delivery"]["latest"]["delivery_status"],
        "submitted_not_seen"
    );
    ok(f.agent(1, d.observe()));
    assert_eq!(ok(f.agent(1, d.pending()))["pending"], json!([]));
    assert_eq!(
        ok(f.agent(1, AgentOp::Identity))["inbox_delivery"]["latest"]["delivery_status"],
        "seen"
    );
    assert_eq!(ok(f.agent(0, AgentOp::Inbox)), json!([]));
}

#[test]
fn quip_routing_rechecks_permission_and_the_claimed_prompt() {
    let mut f = Fixture::new();
    let d = quip_relay(&mut f);
    let policy = config::load(f.home.path()).unwrap().policy;
    ok(f.owner(OwnerOp::SetPolicy {
        policy: Policy::default(),
    }));
    assert!(error(f.agent(1, d.claim())).contains("unavailable"));
    assert_eq!(f.count(), 0);
    ok(f.owner(OwnerOp::SetPolicy {
        policy: policy.clone(),
    }));
    ok(f.agent(1, d.claim()));
    ok(f.owner(OwnerOp::SetPolicy {
        policy: Policy::default(),
    }));
    assert_eq!(recipients(&mut f)["agents"], json!([]));
    assert_eq!(ok(f.agent(1, d.read()))["eligible"], false);
    ok(f.owner(OwnerOp::SetPolicy { policy }));
    assert_eq!(recipients(&mut f)["agents"], json!([f.agents[1]]));
    let identity = ok(f.agent(0, AgentOp::Identity));
    ok(f.agent(
        0,
        AgentOp::Rename {
            name: "updated".into(),
            expected_generation: identity["registration_generation"].as_u64().unwrap(),
        },
    ));
    assert_eq!(recipients(&mut f)["agents"], json!([]));
    assert_eq!(ok(f.agent(1, d.read()))["eligible"], false);
}

#[test]
fn uncertain_dispatches_on_other_hosts_do_not_route_a_retry() {
    let mut f = Fixture::new();
    for target in [
        WakeTarget::Codex {
            thread_id: Uuid::now_v7().to_string(),
        },
        WakeTarget::ClaudeCode {
            session_id: Uuid::new_v4().to_string(),
        },
    ] {
        let d = Direct {
            message: f.send(),
            attempt: Uuid::new_v4().to_string(),
            target,
            turn: Uuid::new_v4().to_string(),
        };
        ok(f.agent(1, d.claim()));
        assert_eq!(recipients(&mut f)["agents"], json!([]));
        f.advance(6);
    }
}

#[test]
fn quip_skips_seen_acknowledged_expired_fenced_and_started_work() {
    for condition in ["seen", "acknowledged", "expired", "restore", "work"] {
        let mut f = Fixture::new();
        let d = quip_relay(&mut f);
        ok(f.agent(1, d.claim()));
        match condition {
            "seen" => {
                ok(f.agent(1, AgentOp::Inbox));
            }
            "acknowledged" => {
                ok(f.agent(
                    1,
                    AgentOp::Ack {
                        message_id: d.message.clone(),
                    },
                ));
            }
            "expired" => {
                f.db().execute(
                    "UPDATE messages SET payload=json_set(payload,'$.expires_at',0) WHERE id=?1",
                    [&d.message],
                ).unwrap();
            }
            "restore" => {
                f.db()
                    .execute(
                        "INSERT INTO restore_fenced_wakes VALUES(?1,'peer',X'00',X'00')",
                        [&d.message],
                    )
                    .unwrap();
            }
            "work" => {
                ok(f.agent(
                    1,
                    AgentOp::WorkBegin {
                        message_id: d.message.clone(),
                        expect_revision: 0,
                        description: "manual review".into(),
                    },
                ));
            }
            _ => unreachable!(),
        }
        assert_eq!(recipients(&mut f)["agents"], json!([]), "{condition}");
        let read = ok(f.agent(1, d.read()));
        assert_eq!(read["eligible"], false, "{condition}");
        assert!(read.get("delivery").is_none(), "{condition}");
    }
}
