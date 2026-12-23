use super::*;
use gent_protocol::inbox::{Action, Enrollment, Tag};

fn owner(p: &mut Pair, i: usize, op: Action) -> Result<Value> {
    p.owner(
        i,
        OwnerOp::HumanInbox {
            action: Box::new(op),
        },
    )
}
fn list(p: &mut Pair, i: usize) -> Result<Value> {
    Ok(owner(
        p,
        i,
        Action::List {
            after: None,
            thread: None,
            tag: None,
            pending: false,
        },
    )?["messages"]
        .take())
}
fn post(question: bool) -> AgentOp {
    AgentOp::UserPost {
        request_id: Uuid::now_v7().to_string(),
        question,
        text: "Proceed?".into(),
        tags: vec![],
        fields: if question {
            vec![
                serde_json::from_value(json!({"id":"go","label":"Proceed?","kind":"yes_no"}))
                    .unwrap(),
            ]
        } else {
            vec![]
        },
        reply_to: None,
    }
}
async fn cluster() -> Result<Pair> {
    let mut p = Pair::new().await;
    p.owner(
        0,
        OwnerOp::SetPolicy {
            policy: Policy::cluster_default(),
        },
    )?;
    directory_push_tests::negotiate(&mut p);
    Ok(p)
}
fn enroll(p: &mut Pair, who: usize, tags: &[&str]) -> Result<Value> {
    let chat = p.agents[who].clone();
    owner(
        p,
        0,
        Action::Chat {
            chat,
            enrollment: Enrollment {
                tags: tags.iter().map(|s| s.to_string()).collect(),
                prompt: "Send decisions".into(),
            },
        },
    )
}
#[tokio::test]
async fn human_threads_follow_identity_across_restart_and_unenrollment() -> Result<()> {
    let mut p = cluster().await?;
    assert!(p.agent(1, post(false)).is_err());
    owner(
        &mut p,
        0,
        Action::Tag {
            name: "Work".into(),
            settings: Tag::default(),
        },
    )?;
    enroll(&mut p, 1, &["Work", "General"])?;
    p.pump();
    assert_eq!(
        p.agent(1, AgentOp::UserContext)?["prompt"],
        "Send decisions"
    );
    let question = post(true);
    let sent = p.agent(1, question.clone())?;
    assert_eq!(p.agent(1, question)?["duplicate"], true);
    let message_id = sent["message_id"].as_str().unwrap().to_owned();
    p.agent(1, post(false))?;
    p.pump();
    assert!(
        p.agent(
            0,
            AgentOp::UserResolve {
                message_id: message_id.clone(),
                withdraw: false
            }
        )
        .is_err()
    );
    let items = list(&mut p, 0)?;
    assert_eq!(items.as_array().unwrap().len(), 2);
    assert_eq!(items[0]["notify"], false);
    assert_eq!(items[1]["needs_input"], true);
    assert_eq!(items[1]["notify"], true);
    let summary = owner(&mut p, 0, Action::Overview)?;
    assert_eq!(summary["pending"], 1);
    assert_eq!(summary["unread"], 2);
    assert_eq!(summary["tags"]["Work"], 2);
    let posted = summary["recent"][&p.agents[1]].clone();
    assert!(posted.as_i64().is_some_and(|at| at > 0));
    let mut query = gent_protocol::inbox::Activity {
        chat: Some(p.agents[1].clone()),
        pending: true,
        unread: true,
        search: "PROCEED?".into(),
        tag: Some("Work".into()),
        ..Default::default()
    };
    let page = owner(&mut p, 0, Action::Activity(query.clone()))?;
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    assert_eq!(page["messages"][0]["id"], message_id);
    owner(
        &mut p,
        0,
        Action::Read {
            message_id: message_id.clone(),
        },
    )?;
    let summary = owner(&mut p, 0, Action::Overview)?;
    assert_eq!(summary["pending"], 1);
    assert_eq!(summary["unread"], 1);
    assert_eq!(summary["recent"][&p.agents[1]], posted);
    assert_eq!(
        owner(&mut p, 0, Action::Activity(query.clone()))?["messages"],
        json!([])
    );
    query.unread = false;
    query.chat = Some(p.agents[0].clone());
    assert_eq!(
        owner(&mut p, 0, Action::Activity(query))?["messages"],
        json!([])
    );
    enroll(&mut p, 1, &[])?;
    p.pump();
    p.reopen(1);
    assert_eq!(p.agent(1, AgentOp::UserContext)?["enrolled"], false);
    let mut reply = Action::Reply {
        request_id: Uuid::now_v7().to_string(),
        message_id: message_id.clone(),
        text: String::new(),
        answers: BTreeMap::from([("go".to_owned(), json!(false))]),
        files: BTreeMap::new(),
        attachments: vec![],
    };
    let receipt = owner(&mut p, 0, reply.clone())?;
    assert_eq!(owner(&mut p, 0, reply.clone())?["duplicate"], true);
    if let Action::Reply { request_id, .. } = &mut reply {
        *request_id = Uuid::now_v7().to_string();
    }
    assert!(owner(&mut p, 0, reply).is_err());
    p.pump();
    let inbound = p.agent(1, AgentOp::Inbox)?;
    assert_eq!(inbound.as_array().unwrap().len(), 1);
    assert!(inbound[0]["text"].as_str().unwrap().ends_with("No"));
    assert_eq!(inbound[0]["id"], receipt["message_id"]);
    let mid = inbound[0]["id"].as_str().unwrap().to_string();
    p.agent(
        1,
        AgentOp::Ack {
            message_id: mid.clone(),
        },
    )?;
    assert!(p.agent(1, AgentOp::UserContext)?.get("pending").is_none());
    let mut follow = post(false);
    if let AgentOp::UserPost { reply_to, .. } = &mut follow {
        *reply_to = Some(mid);
    }
    p.agent(1, follow)?;
    p.pump();
    let items = list(&mut p, 0)?;
    assert_eq!(items[0]["thread"], message_id);
    assert_eq!(items[0]["notify"], true);
    assert_eq!(items[1]["delivery"], "delivered");
    assert_eq!(items[3]["resolution"], "answered");
    Ok(())
}

#[tokio::test]
async fn human_catch_all_imports_only_outstanding_questions_and_never_enrolls() -> Result<()> {
    let mut p = cluster().await?;
    let first = p.agent(1, post(true))?;
    assert_eq!(first["held"], true);
    p.agent(1, post(true))?;
    p.pump();
    assert_eq!(list(&mut p, 0)?, json!([]));
    assert_eq!(
        p.agent(1, AgentOp::UserContext)?["pending"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(p.agent(0, AgentOp::UserContext)?.get("reminder").is_none());
    owner(&mut p, 0, Action::CatchAll { enabled: true })?;
    p.pump();
    assert_eq!(list(&mut p, 0)?.as_array().unwrap().len(), 2);
    assert!(p.agent(1, post(false)).is_err());
    let resolve = AgentOp::UserResolve {
        message_id: first["message_id"].as_str().unwrap().into(),
        withdraw: false,
    };
    p.agent(1, resolve.clone())?;
    assert_eq!(p.agent(1, resolve)?["duplicate"], true);
    assert_eq!(
        p.agent(1, AgentOp::UserContext)?["pending"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    p.pump();
    owner(&mut p, 0, Action::CatchAll { enabled: false })?;
    p.pump();
    let ctx = p.agent(1, AgentOp::UserContext)?;
    assert_eq!(ctx["catch_all"], false);
    assert_eq!(ctx["enrolled"], false);
    let id = ctx["pending"][0]["message_id"].as_str().unwrap();
    p.agent(
        1,
        AgentOp::UserResolve {
            message_id: id.into(),
            withdraw: true,
        },
    )?;
    let ctx = p.agent(1, AgentOp::UserContext)?;
    assert!(ctx.get("pending").is_none() && ctx.get("reminder").is_none());
    p.pump();
    assert!(
        list(&mut p, 0)?
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["needs_input"] == false)
    );
    Ok(())
}

#[tokio::test]
async fn human_catch_all_superseded_before_peer_returns_does_not_import_held_questions()
-> Result<()> {
    let mut p = cluster().await?;
    let held = post(true);
    let id = p.agent(1, held.clone())?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    owner(&mut p, 0, Action::CatchAll { enabled: true })?;
    owner(&mut p, 0, Action::CatchAll { enabled: false })?;
    p.reopen(1);
    p.pump();
    assert_eq!(list(&mut p, 0)?, json!([]));
    let resolve = AgentOp::UserResolve {
        message_id: id,
        withdraw: true,
    };
    p.agent(1, resolve.clone())?;
    assert_eq!(p.agent(1, resolve)?["duplicate"], true);
    assert_eq!(p.agent(1, held)?["duplicate"], true);
    owner(&mut p, 0, Action::CatchAll { enabled: true })?;
    p.pump();
    assert_eq!(list(&mut p, 0)?, json!([]));
    Ok(())
}

#[tokio::test]
async fn human_late_follow_up_keeps_thread_and_an_ordinary_reply_returns_once() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["General"])?;
    p.pump();
    let id = p.agent(1, post(false))?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    p.pump();
    let answer = Action::Reply {
        message_id: id.clone(),
        request_id: Uuid::now_v7().to_string(),
        text: "Tell me more".into(),
        answers: Default::default(),
        files: Default::default(),
        attachments: vec![],
    };
    let first = owner(&mut p, 0, answer.clone())?;
    p.reopen(0);
    p.pump();
    assert_eq!(owner(&mut p, 1, answer)?["duplicate"], true);
    let mid = first["message_id"].as_str().unwrap().to_owned();
    let ordinary = AgentOp::Reply {
        message_id: mid.clone(),
        request_id: Uuid::now_v7().to_string(),
        text: "Build ready".into(),
        files: vec![],
        file_ids: vec![],
    };
    p.agent(1, ordinary.clone())?;
    assert_eq!(p.agent(1, ordinary)?["duplicate"], true);
    p.pump();
    for i in 0..2 {
        let messages = list(&mut p, i)?;
        assert_eq!(messages[0]["thread"], id);
        assert_eq!(messages[0]["text"], "Build ready");
        assert_eq!(messages[0]["notify"], true);
        assert_eq!(messages.as_array().unwrap().len(), 3);
    }
    assert_eq!(p.retire_history(0)["messages_removed"], 2);
    // The ordinary exchange is gone and the node authorization has expired.
    // Only fresh authority can admit a new reply into this surviving thread.
    assert!(list(&mut p, 0).is_err());
    let node = &p.stores[0];
    let renewal = node.identity.state(&node.db)?.renew(
        &node.identity.signing_owner(&node.db)?,
        (now() + 9 * 86400) as u64,
    )?;
    node.identity.apply(&node.db, renewal)?;
    p.reopen(0);
    let new_id = p.agent(0, AgentOp::RequestIds { count: 1 })?["request_ids"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let late = Action::Reply {
        message_id: mid,
        request_id: new_id,
        text: "Any news?".into(),
        answers: Default::default(),
        files: Default::default(),
        attachments: vec![],
    };
    let sent = owner(&mut p, 0, late)?;
    assert_eq!(sent["thread"], id);
    assert_ne!(sent["message_id"], first["message_id"]);
    Ok(())
}

#[tokio::test]
async fn human_concurrent_marker_and_offline_reply_converge_after_restart() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["General"])?;
    p.pump();
    let question = post(true);
    let sent = p.agent(1, question.clone())?;
    let id = sent["message_id"].as_str().unwrap().to_owned();
    if let AgentOp::UserPost { request_id, .. } = question {
        assert_ne!(id, crate::messages::message_id(&p.agents[1], &request_id)?);
    }
    p.pump();
    owner(
        &mut p,
        0,
        Action::Read {
            message_id: id.clone(),
        },
    )?;
    p.pump();
    assert_eq!(list(&mut p, 1)?[0]["read"], true);
    assert_eq!(list(&mut p, 1)?[0]["needs_input"], true);
    let reply = Action::Reply {
        request_id: Uuid::now_v7().to_string(),
        message_id: id.clone(),
        text: "Continue".into(),
        answers: BTreeMap::new(),
        files: BTreeMap::new(),
        attachments: vec![],
    };
    owner(&mut p, 0, reply.clone())?;
    assert_eq!(list(&mut p, 0)?[0]["delivery"], "pending");
    p.agent(
        1,
        AgentOp::UserResolve {
            message_id: id.clone(),
            withdraw: false,
        },
    )?;
    p.reopen(0);
    p.reopen(1);
    p.pump();
    assert_eq!(owner(&mut p, 1, reply)?["duplicate"], true);
    for i in 0..2 {
        let thread = list(&mut p, i)?;
        assert_eq!(thread.as_array().unwrap().len(), 2);
        assert_eq!(thread[1]["resolution"], "answered");
        assert_eq!(thread[0]["thread"], id);
    }
    assert_eq!(p.agent(1, AgentOp::Inbox)?.as_array().unwrap().len(), 1);
    assert!(p.agent(1, AgentOp::UserContext)?.get("reminder").is_none());
    Ok(())
}
