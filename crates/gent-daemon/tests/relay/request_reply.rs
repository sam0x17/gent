use super::*;

#[test]
fn response_required_sends_preserve_selection_retry_and_answer_once() {
    let mut f = Fixture::new();
    let selected = ok(f.agent(
        0,
        AgentOp::RelayAttach {
            target: f.agents[1].clone(),
            request_id: Uuid::now_v7().to_string(),
        },
    ));
    let request_id = Uuid::now_v7().to_string();
    let send = AgentOp::RequestReply {
        recipient: f.agents[2].clone(),
        request_id: request_id.clone(),
        text: "A question requiring an answer".into(),
        files: vec![],
        file_ids: vec![],
    };
    let sent = ok(f.agent(0, send.clone()));
    assert_eq!(
        ok(f.agent(0, send.clone()))["message_id"],
        sent["message_id"]
    );
    let current = ok(f.agent(
        0,
        AgentOp::RelayStatus {
            attachment_id: None,
        },
    ));
    assert_eq!(current["attachment"]["id"], selected["attachment"]["id"]);
    assert_eq!(
        f.db()
            .query_row("SELECT COUNT(*) FROM relay_attachments", [], |r| r
                .get::<_, u64>(0))
            .unwrap(),
        1
    );
    let id = sent["message_id"].as_str().unwrap().to_owned();
    let inbox = ok(f.agent(2, AgentOp::Inbox));
    assert_eq!(inbox[0]["id"], id);
    ok(f.agent(
        2,
        AgentOp::Ack {
            message_id: id.clone(),
        },
    ));
    let status = ok(f.agent(
        0,
        AgentOp::RelayTurnStatus {
            turn_id: id.clone(),
            after_message_id: None,
        },
    ));
    assert_eq!(status["state"], "pending");
    assert_eq!(status["received"], true);
    assert_eq!(status["request_acknowledged"], true);
    assert_eq!(status["intake_evidence"], "request_acknowledged");
    f.store = Store::open(f.home.path()).unwrap();
    let reply = AgentOp::Reply {
        message_id: id.clone(),
        request_id: Uuid::now_v7().to_string(),
        text: "The answer".into(),
        files: vec![],
        file_ids: vec![],
    };
    let answered = ok(f.agent(2, reply.clone()));
    assert_eq!(ok(f.agent(2, reply))["message_id"], answered["message_id"]);
    assert!(matches!(
        f.agent(
            2,
            AgentOp::Reply {
                message_id: id.clone(),
                request_id: Uuid::now_v7().to_string(),
                text: "Another answer".into(),
                files: vec![],
                file_ids: vec![]
            }
        ),
        Response::Error(_)
    ));
    assert_eq!(ok(f.agent(0, send))["duplicate"], true);
    let status = ok(f.agent(
        0,
        AgentOp::RelayTurnStatus {
            turn_id: id.clone(),
            after_message_id: None,
        },
    ));
    assert_eq!(status["state"], "completed");
    assert_eq!(status["responses"][0]["text"], "The answer");
    assert!(matches!(
        f.agent(
            1,
            AgentOp::RelayTurnStatus {
                turn_id: id,
                after_message_id: None
            }
        ),
        Response::Error(_)
    ));
    assert!(matches!(
        f.agent(
            0,
            AgentOp::Send {
                recipient: f.agents[2].clone(),
                request_id,
                text: "A question requiring an answer".into(),
                files: vec![],
                file_ids: vec![]
            }
        ),
        Response::Error(_)
    ));
}

#[test]
fn intake_evidence_survives_paging_and_is_independent_of_either_acknowledgment() {
    let mut f = Fixture::new();
    let (_, _, turn) = f.start_turn(1);
    assert_eq!(f.turn(&turn)["intake_evidence"], "unconfirmed");
    let progress = ok(f.agent(1, Fixture::respond(&turn, RelayResponseKind::Progress)));
    let status = f.turn(&turn);
    assert_eq!(status["request_acknowledged"], false);
    assert_eq!(status["intake_evidence"], "target_responded");
    let next = ok(f.agent(
        0,
        AgentOp::RelayTurnStatus {
            turn_id: turn.clone(),
            after_message_id: Some(progress["message_id"].as_str().unwrap().into()),
        },
    ));
    assert_eq!(next["responses"], json!([]));
    assert_eq!(next["intake_evidence"], "target_responded");
    let answer = ok(f.agent(1, Fixture::respond(&turn, RelayResponseKind::Complete)));
    let final_id = answer["message_id"].as_str().unwrap();
    let status = f.turn(&turn);
    assert_eq!(status["state"], "completed");
    assert_eq!(status["received"], false);
    assert_eq!(status["intake_evidence"], "target_responded");
    let check = AgentOp::MessageStatus {
        message_id: final_id.into(),
    };
    let before = ok(f.agent(1, check.clone()));
    assert_eq!(before["state"], "queued");
    assert_eq!(before["recipient_acknowledged"], false);
    let inbox = ok(f.agent(0, AgentOp::Inbox));
    assert!(
        inbox
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == final_id)
    );
    ok(f.agent(
        0,
        AgentOp::Ack {
            message_id: final_id.into(),
        },
    ));
    let after = ok(f.agent(1, check));
    assert_eq!(after["state"], "delivered");
    assert_eq!(after["recipient_acknowledged"], true);
    let inbox = ok(f.agent(0, AgentOp::Inbox));
    assert!(
        !inbox
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == final_id)
    );
    assert_eq!(f.turn(&turn)["final_message_id"], final_id);
}
