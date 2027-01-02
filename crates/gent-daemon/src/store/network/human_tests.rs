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
                ..Default::default()
            },
        },
    )
}
#[tokio::test]
async fn inbox_post_overtakes_unstarted_inventory_and_preserves_chat_priority() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 0, &["General"])?;
    p.pump();
    p.stores[0].execute(Request::Agent {
        credential: config::secret(),
        action: AgentOp::Register {
            name: "unrelated".into(),
            provider: "test".into(),
        },
    })?;
    let item = p.agent(0, post(true))?;
    assert_eq!(item["held"], false);
    let kind = |p: &Pair| -> Result<String> {
        let db = &p.stores[0].db;
        let next = queue::next_id(db, p.stores[1].identity.node.id())?.unwrap();
        Ok(db.query_row(
            "SELECT json_extract(CAST(body AS TEXT),'$.event.kind') FROM network_events WHERE id=?1",
            [next], |r| r.get(0),
        )?)
    };
    assert_eq!(kind(&p)?, "human_inbox");
    p.send(vec![])?;
    assert_eq!(kind(&p)?, "message");
    p.pump();
    assert_eq!(list(&mut p, 1)?[0]["id"], item["message_id"]);
    Ok(())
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
    assert_eq!(summary["tags"]["work"], 2);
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
    // Two Inbox posts and one user reply. Its Gent delivery must not
    // count as a fourth message, even after a retry or on the other node.
    for index in 0..2 {
        let rows = p.owner(index, OwnerOp::Agents)?;
        let chat = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == p.agents[1])
            .unwrap();
        assert_eq!(chat["gent_volume"]["day"], 3);
        assert_eq!(chat["gent_volume"]["total"], 3);
    }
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
    for index in 0..2 {
        let history = owner(&mut p, index, question_replies(None))?;
        let rows = history["messages"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["parent"]["id"], rows[1]["id"]);
        assert_eq!(rows[1]["id"], receipt["message_id"]);
        for row in rows {
            assert_eq!(row["question_id"], message_id);
            assert_eq!(row["needs_input"], false);
            assert!(row.get("handled").is_none());
        }
        let earlier = owner(&mut p, index, question_replies(rows[0]["seq"].as_i64()))?;
        assert_eq!(earlier["messages"], json!([rows[1]]));
        assert_eq!(owner(&mut p, index, Action::Overview)?["pending"], 0);
    }
    Ok(())
}

fn question_replies(after: Option<i64>) -> Action {
    Action::Activity(gent_protocol::inbox::Activity {
        question_replies: true,
        after,
        ..Default::default()
    })
}

#[tokio::test]
async fn human_question_replies_follow_only_the_question_branch() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["General"])?;
    p.pump();
    let mut send = |question, parent| -> Result<String> {
        let mut action = post(question);
        if let AgentOp::UserPost { reply_to, .. } = &mut action {
            *reply_to = parent;
        }
        let result = p.agent(1, action)?;
        p.pump();
        Ok(result["message_id"].as_str().unwrap().to_owned())
    };
    let root = send(false, None)?;
    let ask = send(true, Some(root.clone()))?;
    let reply = send(false, Some(ask.clone()))?;
    send(false, Some(root))?;
    let nested = send(true, Some(reply.clone()))?;
    let follow = send(false, Some(nested.clone()))?;
    p.reopen(0);
    let history = owner(&mut p, 0, question_replies(None))?;
    let rows = history["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], follow);
    assert_eq!(rows[0]["question_id"], nested);
    assert_eq!(rows[1]["id"], reply);
    assert_eq!(rows[1]["question_id"], ask);
    let inbox = owner(&mut p, 0, Action::Revision)?["inbox"]
        .as_str()
        .unwrap()
        .to_owned();
    owner(
        &mut p,
        0,
        Action::DeleteMessages {
            inbox,
            message_ids: vec![ask],
        },
    )?;
    let history = owner(&mut p, 0, question_replies(None))?;
    assert_eq!(history["messages"], json!([rows[0]]));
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
        let rows = p.owner(i, OwnerOp::Agents)?;
        let chat = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == p.agents[1])
            .unwrap();
        assert_eq!(chat["gent_volume"]["total"], 3);
    }
    assert_eq!(p.retire_history(0)["messages_removed"], 2);
    // The ordinary exchange is gone and the node authorization has expired.
    // Only fresh authority can admit a new reply into this surviving thread.
    assert!(list(&mut p, 0).is_err());
    let node = &p.stores[0];
    // Use the request clock advanced by retire_history. Adding nine days to
    // a second wall-clock sample can put the renewal in the node's future.
    let renewal = node.identity.state(&node.db)?.renew(
        &node.identity.signing_owner(&node.db)?,
        requests::diagnostic_clock(&node.db, now())? as u64,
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
    let unread = Action::Unread {
        message_id: id.clone(),
    };
    owner(&mut p, 1, unread.clone())?;
    assert_eq!(owner(&mut p, 1, unread)?["read"], false);
    p.pump();
    p.reopen(0);
    assert_eq!(list(&mut p, 0)?[0]["read"], false);
    let summary = owner(&mut p, 0, Action::Overview)?;
    assert_eq!(summary["pending"], 1);
    assert_eq!(summary["unread"], 1);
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

fn set_availability(p: &Pair, i: usize, value: config::Availability) -> Result<()> {
    config::edit_local(p.homes[i].path(), |cfg| cfg.set_availability(value))
}

fn renew(p: &mut Pair) -> Result<()> {
    for i in 0..2 {
        let other = 1 - i;
        let group: Vec<u8> =
            p.stores[i]
                .db
                .query_row("SELECT outgoing FROM network_links", [], |r| r.get(0))?;
        let receipt = p.stores[other].transport_receipt(&group, false)?;
        p.stores[i].transport_confirm(&group, false, Some(&receipt))?;
        p.stores[i]
            .db
            .execute("UPDATE node_presence SET next_probe_at=0", [])?;
    }
    directory_push_tests::negotiate(p);
    Ok(())
}

#[tokio::test]
async fn human_empty_inbox_discovers_permanent_hosts_and_tracks_live_changes() -> Result<()> {
    use config::Availability::{Always, Occasional};
    let mut p = Pair::new().await;
    let ids = p.stores.each_ref().map(|s| s.local_node_id().to_owned());
    set_availability(&p, 0, Occasional)?;
    set_availability(&p, 1, Always)?;
    directory_push_tests::negotiate(&mut p);
    for i in 0..2 {
        let settings = owner(&mut p, i, Action::Settings)?;
        assert_eq!(settings["revision"], 0);
        assert!(settings["tags"].get("general").is_some());
        assert_eq!(settings["hosts"].as_array().unwrap().len(), 1);
        assert_eq!(settings["hosts"][0]["node"], ids[1]);
        assert_eq!(settings["hosts"][0]["availability"], "always");
        assert_eq!(settings["replicas"][0]["node"], ids[0]);
        assert_eq!(list(&mut p, i)?, json!([]));
        p.reopen(i);
        assert!(!p.stores[i].presence_tick()?);
        assert_eq!(
            owner(&mut p, i, Action::Settings)?["hosts"],
            settings["hosts"]
        );
    }
    // Repeated proofs must not create a background stream of Inbox events.
    for store in &p.stores {
        store.db.execute_batch(
            "CREATE TRIGGER no_empty_repeat BEFORE INSERT ON human_outbox
            BEGIN SELECT RAISE(ABORT,'duplicate availability'); END;",
        )?;
    }
    renew(&mut p)?;
    for store in &p.stores {
        store.db.execute_batch("DROP TRIGGER no_empty_repeat")?;
    }
    set_availability(&p, 0, Always)?;
    renew(&mut p)?;
    let both = owner(&mut p, 0, Action::Settings)?;
    assert_eq!(both["hosts"].as_array().unwrap().len(), 2);
    assert_eq!(both["hosts"], owner(&mut p, 1, Action::Settings)?["hosts"]);
    assert_eq!(both["replicas"], json!([]));
    set_availability(&p, 1, Occasional)?;
    renew(&mut p)?;
    assert_eq!(
        owner(&mut p, 0, Action::Settings)?["hosts"][0]["node"],
        ids[0]
    );
    assert_eq!(owner(&mut p, 1, Action::Settings)?["revision"], 0);
    Ok(())
}

#[tokio::test]
async fn human_fallback_keeps_posts_and_rejoins_permanent_host_without_new_edits() -> Result<()> {
    let mut p = cluster().await?;
    let ids = p.stores.each_ref().map(|s| s.local_node_id().to_owned());
    set_availability(&p, 0, config::Availability::Occasional)?;
    set_availability(&p, 1, config::Availability::Always)?;
    renew(&mut p)?;
    enroll(&mut p, 0, &["General"])?;
    p.pump();
    p.stores[0].db.execute_batch(
        "UPDATE node_presence SET failed_at=verified_at;
        DELETE FROM presence_requests;",
    )?;
    assert_eq!(
        owner(&mut p, 0, Action::Settings)?["hosts"][0]["node"],
        ids[0]
    );
    p.stores[0].db.execute_batch(
        "UPDATE node_presence SET failed_at=NULL,verified_at=0,next_probe_at=1;
        UPDATE wire_peers SET confirmed_at=0;",
    )?;
    assert_eq!(
        owner(&mut p, 0, Action::Settings)?["hosts"][0]["node"],
        ids[0]
    );
    assert!(
        !p.stores[0]
            .db
            .prepare("SELECT 1 FROM presence_requests")?
            .exists([])?
    );
    owner(&mut p, 0, Action::RefreshHosts)?;
    assert!(
        p.stores[0]
            .db
            .prepare("SELECT 1 FROM presence_requests")?
            .exists([])?
    );
    let mid = p.agent(0, post(false))?["message_id"].clone();
    assert_eq!(list(&mut p, 1)?, json!([]));
    renew(&mut p)?;
    assert_eq!(
        owner(&mut p, 0, Action::Settings)?["hosts"][0]["node"],
        ids[1]
    );
    assert_eq!(list(&mut p, 1)?[0]["id"], mid);
    // Removing admin access immediately removes the peer from both lists.
    p.owner(
        0,
        OwnerOp::DelegateConfiguration {
            node_id: ids[1].clone(),
            allow: false,
        },
    )?;
    let settings = owner(&mut p, 0, Action::Settings)?;
    assert_eq!(settings["hosts"][0]["node"], ids[0]);
    assert_eq!(settings["replicas"], json!([]));
    Ok(())
}

fn profile(chat: &str, name: &str, tags: &[&str]) -> Action {
    Action::Chat {
        chat: chat.to_string(),
        enrollment: Enrollment {
            chat_tag: Some(gent_protocol::inbox::ChatTag {
                name: name.into(),
                color: "violet".into(),
                disabled: false,
            }),
            tags: tags.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn human_hashtags_follow_chat_identity_and_shared_tags_are_optional() -> Result<()> {
    let mut p = cluster().await?;
    let [a, b] = p.agents.clone();
    for invalid in [
        "two words",
        "#",
        "-prefix",
        "end-",
        "bad--tag",
        "a/b",
        &"x".repeat(65),
    ] {
        assert!(owner(&mut p, 0, profile(&a, invalid, &[])).is_err());
        assert!(
            owner(
                &mut p,
                0,
                Action::Tag {
                    name: invalid.into(),
                    settings: Tag::default()
                }
            )
            .is_err()
        );
    }
    owner(
        &mut p,
        0,
        Action::Tag {
            name: "#Incidents".into(),
            settings: Tag {
                color: Some("orange".into()),
                ..Default::default()
            },
        },
    )?;
    owner(&mut p, 0, profile(&b, "#Build-Bot", &[]))?;
    assert!(owner(&mut p, 0, profile(&a, "build-bot", &[])).is_err());
    assert!(owner(&mut p, 0, profile(&a, "#general", &[])).is_err());
    assert!(
        owner(
            &mut p,
            0,
            Action::Tag {
                name: "build-bot".into(),
                settings: Tag::default()
            }
        )
        .is_err()
    );
    p.pump();
    p.reopen(1);
    let ctx = p.agent(1, AgentOp::UserContext)?;
    assert_eq!(ctx["enrolled"], true);
    assert_eq!(ctx["chat_tag"], "build-bot");
    assert_eq!(ctx["tags"], json!([]));
    let mut op = post(false);
    if let AgentOp::UserPost { tags, .. } = &mut op {
        tags.push("#incidents".into());
    }
    p.agent(1, op.clone())?;
    if let AgentOp::UserPost {
        tags, request_id, ..
    } = &mut op
    {
        *request_id = Uuid::now_v7().to_string();
        *tags = vec!["build-bot".into()];
    }
    assert!(p.agent(1, op).is_err());
    p.pump();
    owner(&mut p, 0, profile(&b, "deploy", &["general"]))?;
    p.pump();
    p.agent(1, post(false))?;
    p.pump();
    for i in 0..2 {
        let cfg = owner(&mut p, i, Action::Settings)?;
        assert_eq!(cfg["tags"]["incidents"]["color"], "orange");
        assert_eq!(cfg["chats"][&b]["chat_tag"]["color"], "violet");
        let tagged = |name: &str| {
            Action::Activity(gent_protocol::inbox::Activity {
                tag: Some(name.to_string()),
                ..Default::default()
            })
        };
        let history = owner(&mut p, i, tagged("#deploy"))?;
        assert_eq!(history["messages"][0]["tags"], json!(["general"]));
        assert_eq!(history["messages"][1]["tags"], json!(["incidents"]));
        assert_eq!(history["messages"][1]["chat_tag"], "deploy");
        assert_eq!(
            owner(&mut p, i, tagged("#build-bot"))?["messages"],
            json!([])
        );
        assert_eq!(
            owner(&mut p, i, tagged("#incidents"))?["messages"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    Ok(())
}

#[tokio::test]
async fn human_v17_replica_gets_base_then_full_profile_without_duplicate_posts() -> Result<()> {
    let mut p = cluster().await?;
    let chat = p.agents[1].clone();
    for store in &p.stores {
        store.db.execute("UPDATE wire_peers SET version=17", [])?;
    }
    owner(
        &mut p,
        0,
        Action::Tag {
            name: "general".into(),
            settings: Tag {
                color: Some("pink".into()),
                description: "default".into(),
                ..Default::default()
            },
        },
    )?;
    owner(&mut p, 0, profile(&chat, "builder-custom", &["#general"]))?;
    p.pump();
    assert_eq!(p.agent(1, AgentOp::UserContext)?["enrolled"], true);
    let cfg = owner(&mut p, 1, Action::Settings)?;
    assert_eq!(cfg["tags"]["general"]["description"], "default");
    assert!(cfg["tags"]["general"].get("color").is_none());
    assert_ne!(cfg["chats"][&chat]["chat_tag"]["name"], "builder-custom");
    let sent = p.agent(1, post(false))?;
    p.pump();
    owner(
        &mut p,
        0,
        Action::Read {
            message_id: sent["message_id"].as_str().unwrap().into(),
        },
    )?;
    p.pump();
    let before = list(&mut p, 1)?[0]["seq"].clone();
    p.reopen(1);
    renew(&mut p)?;
    p.reopen(1);
    let cfg = owner(&mut p, 1, Action::Settings)?;
    assert_eq!(cfg["tags"]["general"]["color"], "pink");
    assert_eq!(cfg["chats"][&chat]["chat_tag"]["name"], "builder-custom");
    let items = list(&mut p, 1)?;
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["read"], true);
    assert_eq!(items[0]["seq"], before);
    assert_eq!(items[0]["chat_tag"], "builder-custom");
    assert_eq!(owner(&mut p, 1, Action::Overview)?["unread"], 0);
    Ok(())
}

#[tokio::test]
async fn human_unread_replays_after_peer_upgrade() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["General"])?;
    p.pump();
    let sent = p.agent(1, post(false))?;
    let message_id = sent["message_id"].as_str().unwrap().to_owned();
    p.pump();
    owner(
        &mut p,
        0,
        Action::Read {
            message_id: message_id.clone(),
        },
    )?;
    p.pump();
    for store in &p.stores {
        store.db.execute("UPDATE wire_peers SET version=25", [])?;
    }
    owner(
        &mut p,
        0,
        Action::Unread {
            message_id: message_id.clone(),
        },
    )?;
    p.agent(1, post(false))?;
    p.pump();
    assert_eq!(owner(&mut p, 0, Action::Overview)?["unread"], 2);
    assert_eq!(owner(&mut p, 1, Action::Overview)?["unread"], 1);
    renew(&mut p)?;
    assert_eq!(owner(&mut p, 1, Action::Overview)?["unread"], 2);
    owner(&mut p, 1, Action::Read { message_id })?;
    p.pump();
    assert_eq!(owner(&mut p, 0, Action::Overview)?["unread"], 1);
    Ok(())
}

fn delete(name: &str, chat: Option<&str>, settings: &Value) -> Action {
    Action::DeleteTag {
        name: name.into(),
        chat: chat.map(str::to_owned),
        expected: settings["tag_versions"][name].as_str().unwrap().into(),
    }
}

fn create_tag(name: &str) -> AgentOp {
    AgentOp::UserTagCreate {
        name: name.into(),
        description: "Build failures".into(),
        color: Some("orange".into()),
    }
}

#[tokio::test]
async fn human_chat_creates_shared_tag_only_while_enrolled() -> Result<()> {
    let mut p = cluster().await?;
    let [a, b] = p.agents.clone();
    let create = create_tag("#Build-Alerts");
    assert!(p.agent(1, create.clone()).is_err());
    owner(&mut p, 0, Action::CatchAll { enabled: true })?;
    owner(&mut p, 0, profile(&a, "review", &["general"]))?;
    p.pump();
    assert_eq!(p.agent(1, AgentOp::UserContext)?["catch_all"], true);
    assert!(p.agent(1, create.clone()).is_err());
    owner(&mut p, 0, profile(&b, "builder", &[]))?;
    p.pump();
    for invalid in [
        "review",
        "#builder",
        "-bad",
        "bad--tag",
        "two words",
        &"x".repeat(65),
    ] {
        assert!(p.agent(1, create_tag(invalid)).is_err());
    }
    for (color, description) in [
        ("unknown", String::new()),
        ("red", "é".repeat(257)),
        ("red", "multi\nline".into()),
    ] {
        assert!(
            p.agent(
                1,
                AgentOp::UserTagCreate {
                    name: "build-alerts".into(),
                    description,
                    color: Some(color.into()),
                }
            )
            .is_err()
        );
    }
    assert_eq!(p.agent(1, create_tag("#General"))?["created"], false);
    assert_eq!(
        p.agent(1, create.clone())?,
        json!({"name":"build-alerts","created":true})
    );
    let before = owner(&mut p, 1, Action::Settings)?;
    assert_eq!(p.agent(1, create.clone())?["created"], false);
    assert_eq!(
        owner(&mut p, 1, Action::Settings)?["revision"],
        before["revision"]
    );
    assert_eq!(p.agent(1, AgentOp::UserContext)?["tags"], json!([]));
    assert!(list(&mut p, 1)?.as_array().unwrap().is_empty());
    let mut tagged = post(false);
    if let AgentOp::UserPost { tags, .. } = &mut tagged {
        tags.push("build-alerts".into());
    }
    p.agent(1, tagged)?;
    p.pump();
    p.reopen(0);
    let ctx = p.agent(0, AgentOp::UserContext)?;
    assert_eq!(ctx["available_tags"]["build-alerts"], "Build failures");
    assert_eq!(ctx["tags"], json!(["general"]));
    assert_eq!(list(&mut p, 0)?[0]["tags"], json!(["build-alerts"]));
    let cfg = owner(&mut p, 0, Action::Settings)?;
    assert_eq!(cfg["tags"]["build-alerts"]["color"], "orange");
    assert_eq!(cfg["tags"]["build-alerts"]["updates"], "default");
    owner(&mut p, 0, delete("build-alerts", None, &cfg))?;
    p.pump();
    assert!(p.agent(1, create).is_err());
    assert!(
        p.agent(1, AgentOp::UserContext)?["available_tags"]
            .get("build-alerts")
            .is_none()
    );
    enroll(&mut p, 1, &[])?;
    p.pump();
    assert!(p.agent(1, create_tag("other")).is_err());
    Ok(())
}

#[tokio::test]
async fn human_offline_chat_creation_cannot_replace_owner_settings_or_revive_deleted_tags()
-> Result<()> {
    let mut p = cluster().await?;
    let [a, b] = p.agents.clone();
    owner(&mut p, 0, profile(&a, "review", &[]))?;
    owner(&mut p, 0, profile(&b, "builder", &[]))?;
    p.pump();
    // Do not exchange records until both replicas have accepted independent changes.
    for name in ["kept", "deleted"] {
        owner(
            &mut p,
            0,
            Action::Tag {
                name: name.into(),
                settings: Tag {
                    description: "Owner settings".into(),
                    updates: gent_protocol::inbox::Alert::Quiet,
                    ..Default::default()
                },
            },
        )?;
    }
    let cfg = owner(&mut p, 0, Action::Settings)?;
    owner(&mut p, 0, delete("deleted", None, &cfg))?;
    for _ in 0..4 {
        p.agent(1, post(false))?;
    }
    for name in ["kept", "deleted", "same"] {
        assert_eq!(p.agent(1, create_tag(name))?["created"], true);
    }
    p.agent(
        0,
        AgentOp::UserTagCreate {
            name: "same".into(),
            description: "Concurrent".into(),
            color: None,
        },
    )?;
    p.pump();
    let first = owner(&mut p, 0, Action::Settings)?;
    let second = owner(&mut p, 1, Action::Settings)?;
    assert_eq!(first["tags"], second["tags"]);
    assert_eq!(second["tags"]["kept"]["updates"], "quiet");
    assert_eq!(second["tags"]["kept"]["description"], "Owner settings");
    assert!(second["tags"].get("deleted").is_none());
    assert_eq!(second["tags"].as_object().unwrap().len(), 3);
    assert_eq!(p.agent(1, create_tag("kept"))?["created"], false);
    Ok(())
}

#[tokio::test]
async fn human_delete_chat_tag_keeps_threads_and_registration_and_releases_name() -> Result<()> {
    let mut p = cluster().await?;
    let [a, b] = p.agents.clone();
    let saved = owner(&mut p, 0, profile(&b, "builder", &["general"]))?;
    let before = owner(&mut p, 0, Action::Settings)?;
    assert_eq!(saved["tag_version"], before["tag_versions"]["builder"]);
    assert!(owner(&mut p, 0, delete("builder", None, &before)).is_err());
    assert!(owner(&mut p, 0, delete("builder", Some(&a), &before)).is_err());
    owner(&mut p, 0, profile(&b, "builder", &[]))?;
    assert!(owner(&mut p, 0, delete("builder", Some(&b), &before)).is_err());
    p.pump();
    let cfg = owner(&mut p, 0, Action::Settings)?;
    let question = p.agent(1, post(true))?;
    p.pump();
    owner(&mut p, 0, delete("builder", Some(&b), &cfg))?;
    p.pump();
    p.reopen(1);
    for i in 0..2 {
        assert!(
            owner(&mut p, i, Action::Settings)?["chats"]
                .get(&b)
                .is_none()
        );
        let rows = list(&mut p, i)?;
        assert_eq!(rows[0]["id"], question["message_id"]);
        assert_eq!(rows[0]["needs_input"], true);
        assert!(rows[0].get("chat_tag").is_none());
    }
    assert_eq!(p.agent(1, AgentOp::UserContext)?["enrolled"], false);
    assert!(p.agent(1, post(false)).is_err());
    owner(&mut p, 0, profile(&a, "builder", &[]))?;
    assert!(owner(&mut p, 0, delete("builder", Some(&b), &cfg)).is_err());
    owner(&mut p, 0, profile(&b, "other", &[]))?;
    p.pump();
    assert_eq!(list(&mut p, 1)?[0]["chat_tag"], "other");
    Ok(())
}

#[tokio::test]
async fn human_delete_shared_tag_is_replicated_and_recreation_starts_empty() -> Result<()> {
    let mut p = cluster().await?;
    let [a, b] = p.agents.clone();
    let create = || Action::Tag {
        name: "work".into(),
        settings: Tag::default(),
    };
    let tagged = || {
        Action::Activity(gent_protocol::inbox::Activity {
            tag: Some("work".into()),
            ..Default::default()
        })
    };
    owner(&mut p, 0, create())?;
    owner(&mut p, 0, profile(&b, "builder", &["work", "general"]))?;
    owner(&mut p, 0, profile(&a, "qa", &["work"]))?;
    p.pump();
    let old = p.agent(1, post(false))?;
    let mid = p.agent(0, post(false))?["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    owner(
        &mut p,
        0,
        Action::Retag {
            message_id: mid,
            tags: vec!["work".into()],
        },
    )?;
    p.pump();
    let before = owner(&mut p, 1, Action::Settings)?;
    assert!(
        owner(
            &mut p,
            1,
            Action::DeleteTag {
                name: "General".into(),
                chat: None,
                expected: String::new()
            }
        )
        .is_err()
    );
    assert!(owner(&mut p, 1, delete("work", Some(&b), &before)).is_err());
    let remove = delete("work", None, &before);
    owner(&mut p, 1, remove.clone())?;
    p.pump();
    p.reopen(0);
    for i in 0..2 {
        let cfg = owner(&mut p, i, Action::Settings)?;
        assert!(cfg["tags"].get("work").is_none());
        assert_eq!(cfg["chats"][&b]["tags"], json!(["general"]));
        assert_eq!(cfg["chats"][&a]["tags"], json!([]));
        assert_eq!(p.agent(i, AgentOp::UserContext)?["enrolled"], true);
        assert!(
            p.agent(i, AgentOp::UserContext)?["available_tags"]
                .get("work")
                .is_none()
        );
        assert!(
            owner(&mut p, i, Action::Overview)?["tags"]
                .get("work")
                .is_none()
        );
        assert_eq!(owner(&mut p, i, tagged())?["messages"], json!([]));
        assert_eq!(list(&mut p, i)?.as_array().unwrap().len(), 2);
    }
    owner(&mut p, 1, create())?;
    assert!(owner(&mut p, 1, remove).is_err());
    p.pump();
    p.agent(0, post(false))?;
    owner(&mut p, 0, profile(&a, "qa", &["work"]))?;
    let fresh = p.agent(0, post(false))?;
    p.pump();
    for i in 0..2 {
        let filtered = owner(&mut p, i, tagged())?;
        assert_eq!(filtered["messages"].as_array().unwrap().len(), 1);
        assert_eq!(filtered["messages"][0]["id"], fresh["message_id"]);
        let rows = list(&mut p, i)?;
        let original = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == old["message_id"])
            .unwrap();
        assert_eq!(original["tags"], json!(["general"]));
    }
    Ok(())
}

#[tokio::test]
async fn human_v18_upgrade_replays_deletion_without_losing_an_adjacent_post() -> Result<()> {
    let mut p = cluster().await?;
    let chat = p.agents[0].clone();
    for store in &p.stores {
        store.db.execute("UPDATE wire_peers SET version=18", [])?;
    }
    owner(
        &mut p,
        0,
        Action::Tag {
            name: "news".into(),
            settings: Tag::default(),
        },
    )?;
    owner(&mut p, 0, profile(&chat, "bot", &["general"]))?;
    let cfg = owner(&mut p, 0, Action::Settings)?;
    owner(&mut p, 0, delete("news", None, &cfg))?;
    let post = p.agent(0, post(false))?;
    p.pump();
    assert!(
        owner(&mut p, 1, Action::Settings)?["tags"]
            .get("news")
            .is_some()
    );
    assert_eq!(list(&mut p, 1)?[0]["id"], post["message_id"]);
    renew(&mut p)?;
    assert!(
        owner(&mut p, 1, Action::Settings)?["tags"]
            .get("news")
            .is_none()
    );
    assert_eq!(list(&mut p, 1)?.as_array().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn room_sends_are_atomic_bound_to_membership_and_reply_per_chat() -> Result<()> {
    let mut p = cluster().await?;
    owner(
        &mut p,
        0,
        Action::Tag {
            name: "alerts".into(),
            settings: Tag::default(),
        },
    )?;
    for i in 0..2 {
        enroll(&mut p, i, &["alerts", "general"])?;
    }
    p.pump();
    let settings = owner(&mut p, 0, Action::Settings)?;
    let mut both = p.agents.to_vec();
    both.sort();
    let compose = |tag: &str, recipients: Vec<String>| Action::Send {
        request_id: Uuid::now_v7().to_string(),
        tag: tag.into(),
        expected: settings["tag_versions"][tag].as_str().unwrap_or("").into(),
        text: "Status please".into(),
        attachments: vec![],
        recipients,
    };
    for name in ["general", "all-messages", "unknown"] {
        assert!(owner(&mut p, 0, compose(name, both.clone())).is_err());
    }
    let one = vec![p.agents[1].clone()];
    let direct = settings["chats"][&one[0]]["chat_tag"]["name"]
        .as_str()
        .unwrap();
    assert!(owner(&mut p, 0, compose(direct, both.clone())).is_err());
    assert!(owner(&mut p, 0, compose("alerts", one.clone())).is_err());
    assert!(list(&mut p, 0)?.as_array().unwrap().is_empty());
    let first = owner(&mut p, 0, compose(direct, one.clone()))?;
    p.pump();
    assert!(p.agent(0, AgentOp::Inbox)?.as_array().unwrap().is_empty());
    let direct_id = first["messages"][&one[0]].as_str().unwrap();
    assert_eq!(p.agent(1, AgentOp::Inbox)?[0]["id"], direct_id);
    p.agent(
        1,
        AgentOp::Ack {
            message_id: direct_id.into(),
        },
    )?;
    let question = p.agent(1, post(true))?;
    p.pump();
    let batch = compose("alerts", both.clone());
    let mut stale = batch.clone();
    if let Action::Send { expected, .. } = &mut stale {
        expected.push('0');
    }
    assert!(owner(&mut p, 0, stale).is_err());
    // Fail after the first Gent message and its Inbox item were admitted.
    // Neither may escape the outer transaction, even on exact retry.
    let before = list(&mut p, 0)?;
    let count = |p: &Pair| {
        p.stores[0]
            .db
            .query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0))
    };
    let messages = count(&p)?;
    p.stores[0].db.execute_batch(
        "CREATE TEMP TRIGGER fail_second BEFORE INSERT ON messages
         WHEN EXISTS (SELECT 1 FROM human_items WHERE json_extract(doc,'$.text')='Status please'
                      AND json_array_length(doc,'$.tags')=1 AND json_extract(doc,'$.tags[0]')='alerts')
         BEGIN SELECT RAISE(ABORT,'second delivery failed'); END;"
    )?;
    let failed = owner(&mut p, 0, batch.clone()).unwrap_err();
    assert!(format!("{failed:#}").contains("second delivery failed"));
    p.stores[0].db.execute_batch("DROP TRIGGER fail_second")?;
    assert_eq!(count(&p)?, messages);
    assert_eq!(list(&mut p, 0)?, before);
    let receipt = owner(&mut p, 0, batch.clone())?;
    assert_eq!(receipt["duplicate"], false);
    assert_ne!(receipt["messages"][&both[0]], receipt["messages"][&both[1]]);
    p.pump();
    for i in 0..2 {
        let inbox = p.agent(i, AgentOp::Inbox)?;
        assert_eq!(inbox.as_array().unwrap().len(), 1);
        let mid = receipt["messages"][&p.agents[i]].as_str().unwrap();
        assert_eq!(inbox[0]["id"], mid);
        assert!(
            inbox[0]["text"]
                .as_str()
                .unwrap()
                .ends_with("Status please")
        );
        p.agent(
            i,
            AgentOp::Ack {
                message_id: mid.into(),
            },
        )?;
    }
    assert_eq!(owner(&mut p, 0, Action::Overview)?["pending"], 1);
    let mid = receipt["messages"][&one[0]].as_str().unwrap();
    p.agent(
        1,
        AgentOp::Reply {
            message_id: mid.into(),
            request_id: Uuid::now_v7().to_string(),
            text: "Ready".into(),
            files: vec![],
            file_ids: vec![],
        },
    )?;
    p.pump();
    let rows = list(&mut p, 0)?;
    assert_eq!(rows[0]["thread"], mid);
    assert_eq!(rows[0]["chat"], one[0]);
    assert_eq!(rows[0]["text"], "Ready");
    owner(
        &mut p,
        0,
        Action::Reply {
            request_id: Uuid::now_v7().to_string(),
            message_id: question["message_id"].as_str().unwrap().into(),
            text: "Just you".into(),
            answers: Default::default(),
            files: Default::default(),
            attachments: vec![],
        },
    )?;
    p.pump();
    assert_eq!(p.agent(0, AgentOp::Inbox)?, json!([]));
    assert_eq!(p.agent(1, AgentOp::Inbox)?.as_array().unwrap().len(), 1);
    assert_eq!(owner(&mut p, 0, Action::Overview)?["pending"], 0);
    enroll(&mut p, 0, &["general"])?;
    p.pump();
    assert!(owner(&mut p, 0, compose("alerts", both)).is_err());
    p.reopen(0);
    for i in 0..2 {
        let retry = owner(&mut p, i, batch.clone())?;
        assert_eq!(retry["duplicate"], true);
        assert_eq!(retry["messages"], receipt["messages"]);
    }
    let inbox = owner(&mut p, 0, Action::Revision)?["inbox"]
        .as_str()
        .unwrap()
        .to_owned();
    let delete = |ids| Action::DeleteMessages {
        inbox: inbox.clone(),
        message_ids: ids,
    };
    let ids: Vec<String> = receipt["messages"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert!(owner(&mut p, 0, delete(vec![ids[0].clone(), direct_id.into()])).is_err());
    assert_eq!(owner(&mut p, 0, delete(ids.clone()))?["deleted"], 2);
    p.pump();
    for i in 0..2 {
        let rows = list(&mut p, i)?;
        let rows = rows.as_array().unwrap();
        assert!(
            rows.iter()
                .any(|m| m["thread"] == mid && m["text"] == "Ready")
        );
        assert!(rows.iter().all(|m| !ids.iter().any(|id| m["id"] == *id)));
        assert_eq!(owner(&mut p, i, batch.clone())?["duplicate"], true);
    }
    let mut changed = batch;
    if let Action::Send { text, .. } = &mut changed {
        text.push('!');
    }
    assert!(owner(&mut p, 0, changed).is_err());
    Ok(())
}

#[tokio::test]
async fn deleting_an_inbox_question_replicates_without_answer_or_resurrection() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["general"])?;
    p.pump();
    let question = post(true);
    let q = p.agent(1, question.clone())?;
    let mid = q["message_id"].as_str().unwrap().to_string();
    let update = p.agent(1, post(false))?;
    p.pump();
    let scope = owner(&mut p, 0, Action::Revision)?["inbox"]
        .as_str()
        .unwrap()
        .to_owned();
    let delete = |scope: String| Action::DeleteMessages {
        inbox: scope,
        message_ids: vec![mid.clone()],
    };
    assert!(owner(&mut p, 0, delete("different".into())).is_err());
    let remove = delete(scope);
    assert_eq!(owner(&mut p, 0, remove.clone())?["deleted"], 1);
    assert_eq!(owner(&mut p, 0, remove.clone())?["deleted"], 0);
    assert!(
        owner(
            &mut p,
            0,
            Action::Reply {
                message_id: mid.clone(),
                request_id: Uuid::now_v7().to_string(),
                text: "late".into(),
                answers: Default::default(),
                files: Default::default(),
                attachments: vec![]
            }
        )
        .is_err()
    );
    // A stale peer sends its original body again under a higher clock.
    p.stores[1].db.execute(
        "UPDATE human_items SET clock=clock+500 WHERE k=?1",
        [format!("m/{mid}")],
    )?;
    p.stores[1]
        .db
        .execute("UPDATE human_peers SET cursor=0", [])?;
    p.agent(1, post(false))?;
    p.pump();
    p.reopen(1);
    assert_eq!(p.agent(1, question)?["duplicate"], true);
    assert_eq!(p.agent(1, AgentOp::Inbox)?, json!([]));
    assert!(p.agent(1, AgentOp::UserContext)?.get("pending").is_none());
    for i in 0..2 {
        let visible = list(&mut p, i)?;
        let rows = visible.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r["id"] == update["message_id"]));
        assert!(rows.iter().all(|r| r["id"] != mid));
        let totals = owner(&mut p, i, Action::Overview)?;
        assert_eq!(totals["pending"], 0);
        assert_eq!(totals["unread"], 2);
        let page = owner(&mut p, i, Action::Deletions { after: 0 })?;
        assert_eq!(page["ids"], json!([mid]));
        assert_eq!(
            page["through"],
            owner(&mut p, i, Action::Revision)?["deleted_through"]
        );
        let after = page["through"].as_i64().unwrap();
        assert_eq!(
            owner(&mut p, i, Action::Deletions { after })?["ids"],
            json!([])
        );
        let stored: String = p.stores[i].db.query_row(
            "SELECT doc FROM human_latest WHERE k=?1",
            [format!("m/{mid}")],
            |r| r.get(0),
        )?;
        assert!(!stored.contains("Proceed?"));
        assert_eq!(serde_json::from_str::<Value>(&stored)?["deleted"], true);
        assert!(
            owner(
                &mut p,
                i,
                Action::Retag {
                    message_id: mid.clone(),
                    tags: vec![]
                }
            )
            .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn older_peers_receive_a_read_placeholder_then_the_deletion() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 0, &["general"])?;
    p.pump();
    for store in &p.stores {
        store.db.execute("UPDATE wire_peers SET version=21", [])?;
    }
    let question = p.agent(0, post(true))?;
    p.pump();
    let inbox = owner(&mut p, 0, Action::Revision)?["inbox"]
        .as_str()
        .unwrap()
        .into();
    owner(
        &mut p,
        0,
        Action::DeleteMessages {
            inbox,
            message_ids: vec![question["message_id"].as_str().unwrap().into()],
        },
    )?;
    p.pump();
    let old = list(&mut p, 1)?;
    assert_eq!(old[0]["read"], true);
    assert_eq!(old[0]["text"], "Message deleted");
    assert_eq!(old[0]["needs_input"], false);
    renew(&mut p)?;
    assert_eq!(list(&mut p, 1)?, json!([]));
    Ok(())
}

#[tokio::test]
async fn direct_chat_replies_follow_the_chat_tag_without_enrolling() -> Result<()> {
    let mut p = cluster().await?;
    let chat = p.agents[1].clone();
    let scope = owner(&mut p, 0, Action::Revision)?["inbox"]
        .as_str()
        .unwrap()
        .to_owned();
    let send = |recipient: &str, inbox: &str| Action::Direct {
        request_id: Uuid::now_v7().to_string(),
        chat: recipient.into(),
        inbox: inbox.into(),
        text: "Ready?".into(),
        attachments: vec![],
    };
    assert!(owner(&mut p, 0, send(&chat, "another-account")).is_err());
    assert!(owner(&mut p, 0, send("not-a-chat", &scope)).is_err());
    assert!(owner(&mut p, 0, send(&Uuid::new_v4().to_string(), &scope)).is_err());
    assert_eq!(owner(&mut p, 0, Action::Settings)?["chats"], json!({}));
    let request = send(&chat, &scope);
    let receipt = owner(&mut p, 0, request.clone())?;
    let mid = receipt["messages"][&chat].as_str().unwrap();
    p.pump();
    let inbox = p.agent(1, AgentOp::Inbox)?;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], mid);
    assert_eq!(inbox[0]["relay"]["turn_id"], mid);
    assert_eq!(inbox[0]["relay"]["attachment_id"], mid);
    assert_eq!(inbox[0]["text"], "Ready?");
    assert_eq!(p.agent(1, AgentOp::UserContext)?["enrolled"], false);
    assert!(p.agent(1, post(false)).is_err());
    let respond = |message_id: &str| AgentOp::Reply {
        message_id: message_id.into(),
        request_id: Uuid::now_v7().to_string(),
        text: "Yes".into(),
        files: vec![],
        file_ids: vec![],
    };
    assert!(p.agent(0, respond(mid)).is_err());
    let reply = respond(mid);
    let response = p.agent(1, reply.clone())?;
    assert_eq!(p.agent(1, reply)?["message_id"], response["message_id"]);
    p.pump();
    p.reopen(0);
    for i in 0..2 {
        assert_eq!(owner(&mut p, i, request.clone())?["duplicate"], true);
        let settings = owner(&mut p, i, Action::Settings)?;
        let tag = &settings["chats"][&chat]["chat_tag"];
        assert_eq!(tag["disabled"], true);
        let name = tag["name"].as_str().unwrap();
        let rows = owner(
            &mut p,
            i,
            Action::Activity(gent_protocol::inbox::Activity {
                tag: Some(name.into()),
                ..Default::default()
            }),
        )?["messages"]
            .take();
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["chat_tag"], name);
        assert_eq!(rows[0]["thread"], mid);
        assert_eq!(rows[0]["reply_to"], mid);
        assert_eq!(rows[0]["notify"], true);
        assert_eq!(rows[0]["text"], "Yes");
        assert_eq!(owner(&mut p, i, Action::Overview)?["chats"][&chat], 1);
    }
    // A direct reply is still the agent's own message, even without enrollment.
    let reply_id = response["message_id"].as_str().unwrap();
    owner(
        &mut p,
        0,
        Action::React {
            inbox: scope.clone(),
            message_id: reply_id.into(),
            reaction: Some(gent_protocol::inbox::Reaction::ThumbsUp),
        },
    )?;
    p.pump();
    let identity = p.agent(1, AgentOp::Identity)?;
    assert_eq!(identity["user_inbox"]["enrolled"], false);
    assert_eq!(
        identity["user_inbox"]["message_feedback"]["items"],
        json!([{"message_id":reply_id,"reaction":"👍"}])
    );
    assert_eq!(p.agent(1, AgentOp::Inbox)?, json!([]));
    let next = owner(
        &mut p,
        0,
        Action::Reply {
            request_id: Uuid::now_v7().to_string(),
            message_id: response["message_id"].as_str().unwrap().into(),
            text: "Still ready?".into(),
            answers: Default::default(),
            files: Default::default(),
            attachments: vec![],
        },
    )?;
    p.pump();
    p.agent(1, respond(next["message_id"].as_str().unwrap()))?;
    p.pump();
    assert_eq!(list(&mut p, 0)?[0]["thread"], mid);
    assert_eq!(p.agent(1, AgentOp::UserContext)?["enrolled"], false);
    owner(&mut p, 0, profile(&chat, "custom-bot", &["general"]))?;
    let custom = owner(&mut p, 0, Action::Settings)?["chats"].take();
    owner(&mut p, 0, send(&chat, &scope))?;
    p.pump();
    assert_eq!(owner(&mut p, 1, Action::Settings)?["chats"], custom);
    assert_eq!(list(&mut p, 1)?[0]["chat_tag"], "custom-bot");
    assert_eq!(p.agent(0, AgentOp::Inbox)?, json!([]));
    let settings = owner(&mut p, 0, Action::Settings)?;
    owner(&mut p, 0, delete("custom-bot", Some(&chat), &settings))?;
    assert_eq!(owner(&mut p, 0, request)?["duplicate"], true);
    assert_eq!(owner(&mut p, 0, Action::Settings)?["chats"], json!({}));
    Ok(())
}

#[tokio::test]
async fn private_inbox_request_routes_only_sealed_input_without_chat_enrollment() -> Result<()> {
    private_inbox_trial(None, 22, false).await
}

#[tokio::test]
async fn signed_instructions_follow_upgrades_and_clear_after_claim() -> Result<()> {
    let prompt = gent_protocol::secret_handoff::EntryPrompt {
        message: Some("Review the staging app before continuing.".into()),
        url: Some("https://example.org/consent?mode=test&service=staging".into()),
    };
    private_inbox_trial(Some(prompt), 24, false).await
}

#[tokio::test]
async fn private_pipe_input_is_signed_and_hidden_until_upgrade() -> Result<()> {
    private_inbox_trial(None, 30, true).await
}

#[tokio::test]
async fn private_pipe_viewer_is_single_claim_and_never_replicates_values() -> Result<()> {
    use gent_protocol::secret_handoff::{EntryAction as Op, PrivateKind, PrivateRoute};
    for desktop in [0, 1] {
        let mut p = cluster().await?;
        let ready = private_ready(&mut p, String::new())?;
        let route = PrivateRoute {
            kind: PrivateKind::Show,
            node_id: ready.collector.node_id.clone(),
            node_name: ready.collector.node_name.clone(),
            program: None,
        };
        let op = |action| OwnerOp::SecretEntry {
            action: Box::new(action),
        };
        let card = p.owner(
            1,
            op(Op::Publish {
                ready: ready.clone(),
                route: Some(route.clone()),
                prompt: None,
            }),
        )?;
        let id = card["id"].as_str().unwrap().to_owned();
        p.pump();
        let key = age::x25519::Identity::generate();
        let public_key = key.to_public().to_string();
        let other = age::x25519::Identity::generate().to_public().to_string();
        let armor = age::encrypt_and_armor(&key.to_public(), b"synthetic-view-only")?;
        let viewer = op(Op::Viewer {
            ready: ready.clone(),
        });
        assert!(p.owner(1, viewer.clone())?.is_null());
        assert!(p.owner(0, viewer.clone()).is_err());
        for pipe in [false, true] {
            assert!(
                p.owner(
                    desktop,
                    op(Op::Review {
                        id: id.clone(),
                        pipe
                    })
                )
                .is_err()
            );
        }
        assert!(
            p.owner(
                desktop,
                op(Op::Submit {
                    id: id.clone(),
                    binding: "unavailable".into(),
                    armor: armor.clone()
                })
            )
            .is_err()
        );
        let view = |k: &str| {
            op(Op::View {
                id: id.clone(),
                public_key: k.into(),
            })
        };
        assert!(p.owner(desktop, view(&public_key))?.is_null());
        p.pump();
        assert!(p.owner(desktop, view(&other)).is_err());
        assert_eq!(p.owner(1, viewer.clone())?, public_key);
        let deliver = |k: &str| {
            op(Op::DeliverView {
                ready: ready.clone(),
                public_key: k.into(),
                armor: armor.clone(),
            })
        };
        assert!(p.owner(1, deliver(&other)).is_err());
        assert!(p.owner(0, deliver(&public_key)).is_err());
        p.owner(1, deliver(&public_key))?;
        assert!(p.owner(1, deliver(&public_key)).is_err());
        p.pump();
        assert!(p.owner(1, viewer).is_err());
        assert_eq!(p.owner(desktop, view(&public_key))?["armor"], armor);
        assert!(p.owner(1 - desktop, view(&public_key)).is_err());
        for i in 0..2 {
            let items = list(&mut p, i)?;
            assert_eq!(items[0]["secret_entry"]["state"], "installed");
            assert_eq!(items[0]["secret_entry"]["route"], json!(route));
            assert_eq!(items[0]["needs_input"], false);
            for forbidden in ["synthetic-view-only", "AGE ENCRYPTED", &public_key] {
                assert!(!items.to_string().contains(forbidden));
            }
        }
        p.stores[desktop]
            .db
            .execute("UPDATE secret_views SET expires=0", [])?;
        assert!(p.owner(desktop, view(&public_key)).is_err());
    }
    Ok(())
}

fn private_ready(p: &mut Pair, public_key: String) -> Result<gent_protocol::secret_handoff::Ready> {
    use gent_protocol::secret_handoff::{Endpoint, Ready};
    let who = p.agent(1, AgentOp::Identity)?;
    let local = Endpoint {
        chat_id: p.agents[1].clone(),
        node_id: p.stores[1].config.node.id.clone(),
        node_name: p.stores[1].config.node.name.clone(),
        chat_name: who["agent"]["name"].as_str().unwrap().into(),
        generation: who["registration_generation"].as_u64().unwrap(),
    };
    Ok(Ready {
        cluster_id: p.stores[1].config.cluster.id.clone(),
        request_id: Uuid::now_v7().to_string(),
        purpose: "Synthetic test".into(),
        collector: local.clone(),
        recipient: local.clone(),
        public_key,
    })
}

async fn private_inbox_trial(
    prompt: Option<gent_protocol::secret_handoff::EntryPrompt>,
    legacy: u8,
    pipe: bool,
) -> Result<()> {
    use gent_protocol::secret_handoff::{EntryAction as Op, EntryState, PrivateKind, PrivateRoute};
    let mut p = cluster().await?;
    let key = age::x25519::Identity::generate();
    let ready = private_ready(&mut p, key.to_public().to_string())?;
    let request_id = ready.request_id.clone();
    let local = ready.collector.clone();
    let route = pipe.then(|| PrivateRoute {
        kind: PrivateKind::ShellInput,
        node_id: p.stores[0].config.node.id.clone(),
        node_name: p.stores[0].config.node.name.clone(),
        program: Some("/fixture/sign-in".into()),
    });
    let op = |action| OwnerOp::SecretEntry {
        action: Box::new(action),
    };
    let publish = op(Op::Publish {
        route: route.clone(),
        ready: ready.clone(),
        prompt: prompt.clone(),
    });
    assert!(p.owner(0, publish.clone()).is_err());
    for store in &p.stores {
        store
            .db
            .execute("UPDATE wire_peers SET version=?1", [legacy])?;
    }
    let card = p.owner(1, publish.clone())?;
    let id = card["id"].as_str().unwrap().to_owned();
    assert_eq!(p.owner(1, publish)?, card);
    if let Some(context) = &prompt {
        let mut changed = context.clone();
        changed.url = Some("https://example.org/changed".into());
        assert!(
            p.owner(
                1,
                op(Op::Publish {
                    route: route.clone(),
                    ready: ready.clone(),
                    prompt: Some(changed)
                })
            )
            .is_err()
        );
    }
    p.pump();
    assert_eq!(list(&mut p, 0)?, json!([]), "no text reply on legacy peers");
    renew(&mut p)?;
    assert_eq!(p.agent(1, AgentOp::UserContext)?["enrolled"], false);
    assert!(p.agent(1, AgentOp::UserContext)?.get("pending").is_none());
    let items = list(&mut p, 0)?;
    assert_eq!(items[0]["secret_entry"]["state"], "pending");
    assert!(items[0]["chat_tag"].is_string());
    assert_eq!(items[0]["needs_input"], true);
    assert!(!items.to_string().contains(&ready.public_key));
    assert!(!items.to_string().contains("example.org"));
    assert!(
        owner(
            &mut p,
            0,
            Action::Reply {
                message_id: id.clone(),
                request_id: Uuid::now_v7().to_string(),
                text: "never route private answers here".into(),
                answers: BTreeMap::new(),
                files: BTreeMap::new(),
                attachments: vec![]
            }
        )
        .is_err()
    );
    assert!(
        p.agent(
            1,
            AgentOp::UserResolve {
                message_id: id.clone(),
                withdraw: false
            }
        )
        .is_err()
    );
    assert!(
        p.owner(
            0,
            op(Op::Review {
                id: id.clone(),
                pipe: !pipe
            })
        )
        .is_err()
    );
    let review = op(Op::Review {
        id: id.clone(),
        pipe,
    });
    let stored: String = p.stores[0].db.query_row(
        "SELECT card FROM human_items WHERE card IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    p.stores[0].db.execute(
        "UPDATE human_items SET card='invalid' WHERE card IS NOT NULL",
        [],
    )?;
    assert!(p.owner(0, review.clone()).is_err());
    assert_eq!(list(&mut p, 0)?[0]["secret_entry"]["state"], "unavailable");
    p.stores[0].db.execute(
        "UPDATE human_items SET card=?1 WHERE card IS NOT NULL",
        [stored],
    )?;
    let verified = p.owner(0, review.clone())?;
    assert_eq!(verified["ready"], json!(ready));
    assert_eq!(verified["route"], json!(route));
    assert_eq!(verified["prompt"], json!(prompt));
    let synthetic = b"synthetic-fixture";
    let armor = age::encrypt_and_armor(&key.to_public(), synthetic)?;
    let submit = |binding: String| {
        op(Op::Submit {
            id: id.clone(),
            binding,
            armor: armor.clone(),
        })
    };
    assert!(p.owner(0, submit("wrong".into())).is_err());
    let entry = submit(verified["binding"].as_str().unwrap().to_owned());
    // A five-minute card can outlive the 90-second capability proof.
    // Review must actively refresh that proof on a quiet link, without
    // accepting a previous binding, returning the link or storing an answer.
    let db = &p.stores[0].db;
    db.execute_batch(
        "UPDATE wire_peers SET confirmed_at=confirmed_at-100;
         UPDATE node_presence SET next_probe_at=0;
         DELETE FROM presence_requests;",
    )?;
    assert!(p.owner(0, entry.clone()).is_err());
    for _ in 0..2 {
        assert_eq!(
            p.owner(0, review.clone())?,
            json!({"waiting_for":"connection"})
        );
    }
    let db = &p.stores[0].db;
    let requested: Vec<String> = db
        .prepare("SELECT peer FROM presence_requests")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(requested, std::slice::from_ref(&local.node_id));
    assert!(!db.prepare("SELECT 1 FROM secret_answers")?.exists([])?);
    assert!(p.stores[0].presence_tick()?);
    p.pump();
    assert_eq!(p.owner(0, review.clone())?, verified);
    assert_eq!(p.owner(0, entry.clone())?, json!({"submitted":true}));
    assert!(p.owner(0, entry).is_err());
    let submitted = list(&mut p, 0)?;
    assert_eq!(submitted[0]["secret_entry"]["submitted"], true);
    assert_eq!(submitted[0]["needs_input"], false);
    assert!(p.owner(0, review.clone()).is_err());
    assert_eq!(owner(&mut p, 0, Action::Overview)?["pending"], 0);
    p.pump();
    let collect = op(Op::Collect { ready, pipe });
    assert!(p.owner(0, collect.clone()).is_err());
    assert_eq!(p.owner(1, collect.clone())?, armor);
    let state = |state| {
        op(Op::State {
            chat: local.chat_id.clone(),
            request_id: request_id.clone(),
            state,
        })
    };
    assert!(p.owner(0, state(EntryState::Installed)).is_err());
    p.owner(1, state(EntryState::Entering))?;
    if pipe {
        assert!(p.owner(1, collect).is_err());
    } else {
        assert!(p.owner(1, collect)?.is_null());
    }
    p.owner(1, state(EntryState::Installed))?;
    p.pump();
    assert!(p.owner(0, review).is_err());
    for i in 0..2 {
        let rows = list(&mut p, i)?;
        assert_eq!(rows.as_array().unwrap().len(), 1);
        let m = &rows[0];
        assert_eq!(m["id"], id);
        assert_eq!(m["needs_input"], false);
        assert_eq!(m["read"], true);
        assert_eq!(m["secret_entry"]["state"], "installed");
        assert!(m["text"].as_str().unwrap().contains("••••••••"));
        assert!(!m.to_string().contains("synthetic-fixture"));
        assert!(!m.to_string().contains("AGE ENCRYPTED"));
        let card: String = p.stores[i].db.query_row(
            "SELECT card FROM human_items WHERE card IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        use base64::{Engine, engine::general_purpose::STANDARD};
        let receipt: Value = serde_json::from_slice(&STANDARD.decode(card)?)?;
        assert!(receipt["card"].get("prompt").is_none());
    }
    Ok(())
}

fn edit_profile(previous: &Value, username: &str, avatar: Option<String>) -> Action {
    Action::SetProfile {
        inbox: previous["inbox"].as_str().unwrap().into(),
        expected: previous["version"].as_str().unwrap().into(),
        profile: gent_protocol::inbox::OwnerProfile {
            username: username.into(),
            display_name: Some("Test Name".into()),
            avatar,
        },
    }
}

#[tokio::test]
async fn human_profile_syncs_pixels_after_upgrade_and_removal_survives_restart() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut p = cluster().await?;
    let original = owner(&mut p, 0, Action::Profile)?;
    assert!(original["profile"].is_null());
    let version = owner(&mut p, 0, Action::Revision)?;
    for store in &p.stores {
        store.db.execute("UPDATE wire_peers SET version=23", [])?;
    }
    let mut pixels = vec![0u8; 65536];
    getrandom::fill(&mut pixels)?;
    let avatar = STANDARD.encode(pixels);
    let saved = owner(
        &mut p,
        0,
        edit_profile(&original, "demo-user", Some(avatar.clone())),
    )?;
    assert_eq!(saved["profile"]["avatar"], avatar);
    assert_eq!(
        saved["version"],
        owner(&mut p, 0, Action::Revision)?["owner_version"]
    );
    assert!(owner(&mut p, 0, edit_profile(&original, "stale", None)).is_err());
    p.pump();
    assert_eq!(owner(&mut p, 1, Action::Profile)?, original);
    p.reopen(1);
    renew(&mut p)?;
    assert_eq!(owner(&mut p, 1, Action::Profile)?, saved);
    assert_eq!(
        owner(&mut p, 0, Action::Revision)?["revision"],
        version["revision"]
    );
    assert!(list(&mut p, 1)?.as_array().unwrap().is_empty());
    let cleared = owner(&mut p, 1, edit_profile(&saved, "demo-user", None))?;
    p.pump();
    p.reopen(0);
    assert_eq!(owner(&mut p, 0, Action::Profile)?, cleared);
    assert!(cleared["profile"]["avatar"].is_null());
    Ok(())
}

#[tokio::test]
async fn human_profile_requires_valid_reviewed_edits_and_converges_offline() -> Result<()> {
    let mut p = cluster().await?;
    let original = owner(&mut p, 0, Action::Profile)?;
    for name in ["", " joe", "@joe", "joe/name", "joe\n", "👀"] {
        assert!(owner(&mut p, 0, edit_profile(&original, name, None)).is_err());
    }
    for avatar in ["https://example.org".to_string(), "z".repeat(87384)] {
        assert!(owner(&mut p, 0, edit_profile(&original, "demo", Some(avatar))).is_err());
    }
    let mut wrong = original.clone();
    wrong["inbox"] = json!(Uuid::new_v4());
    assert!(owner(&mut p, 0, edit_profile(&wrong, "wrong", None)).is_err());
    assert_eq!(owner(&mut p, 0, Action::Profile)?, original);
    let a = owner(&mut p, 0, edit_profile(&original, "alice", None))?;
    let b = owner(&mut p, 1, edit_profile(&original, "bob", None))?;
    p.pump();
    let final_profile = owner(&mut p, 0, Action::Profile)?;
    assert_eq!(final_profile, owner(&mut p, 1, Action::Profile)?);
    assert!(final_profile == a || final_profile == b);
    Ok(())
}

#[tokio::test]
async fn human_read_batch_is_scoped_atomic_and_does_not_handle_questions() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["General"])?;
    p.pump();
    let mut send = |question| -> Result<String> {
        Ok(p.agent(1, post(question))?["message_id"]
            .as_str()
            .unwrap()
            .to_owned())
    };
    let first = send(true)?;
    let next = send(false)?;
    let skipped = send(false)?;
    let removed = send(false)?;
    p.pump();
    let inbox = owner(&mut p, 0, Action::Overview)?["inbox"]
        .as_str()
        .unwrap()
        .to_owned();
    let read = |message_ids| Action::ReadMessages {
        inbox: inbox.clone(),
        message_ids,
    };
    let wrong = Action::ReadMessages {
        inbox: Uuid::new_v4().to_string(),
        message_ids: vec![first.clone()],
    };
    assert!(owner(&mut p, 0, wrong).is_err());
    assert!(owner(&mut p, 0, read(vec![first.clone(); 65])).is_err());
    assert!(owner(&mut p, 0, read(vec![first.clone(), "bad".into()])).is_err());
    assert_eq!(owner(&mut p, 0, Action::Overview)?["unread"], 4);
    owner(
        &mut p,
        0,
        Action::DeleteMessages {
            inbox: inbox.clone(),
            message_ids: vec![removed.clone()],
        },
    )?;
    let batch = read(vec![first.clone(), removed, next, first.clone()]);
    let start = owner(&mut p, 0, Action::Revision)?;
    let saved = owner(&mut p, 0, batch.clone())?;
    let end = owner(&mut p, 0, Action::Revision)?;
    assert_eq!(saved["saved"], 2);
    assert_eq!(
        saved["change"],
        json!({"inbox":inbox,"before":start["revision"],"after":end["revision"]})
    );
    let duplicate = owner(&mut p, 0, batch)?;
    assert_eq!(duplicate["saved"], 0);
    assert_eq!(duplicate["change"]["before"], duplicate["change"]["after"]);
    p.pump();
    for node in 0..2 {
        let counts = owner(&mut p, node, Action::Overview)?;
        assert_eq!(counts["pending"], 1);
        assert_eq!(counts["unread"], 1);
        let messages = list(&mut p, node)?;
        let messages = messages.as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert!(messages.iter().all(|m| m["read"] == (m["id"] != skipped)));
    }
    owner(&mut p, 1, Action::Unread { message_id: first })?;
    p.pump();
    assert_eq!(owner(&mut p, 0, Action::Overview)?["unread"], 2);
    Ok(())
}

#[tokio::test]
async fn human_feedback_is_passive_private_and_independent_of_answers() -> Result<()> {
    use gent_protocol::inbox::Reaction::*;
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["General"])?;
    p.pump();
    let msg = p.agent(1, post(true))?;
    let mid = msg["message_id"].as_str().unwrap().to_owned();
    p.pump();
    let scope = owner(&mut p, 0, Action::Revision)?["inbox"]
        .as_str()
        .unwrap()
        .to_owned();
    let react = |reaction| Action::React {
        inbox: scope.clone(),
        message_id: mid.clone(),
        reaction,
    };
    let before = p.agent(1, AgentOp::UserContext)?;
    assert!(before.get("message_feedback").is_none());
    let sequences = [
        list(&mut p, 0)?[0]["seq"].clone(),
        list(&mut p, 1)?[0]["seq"].clone(),
    ];
    owner(
        &mut p,
        0,
        Action::Read {
            message_id: mid.clone(),
        },
    )?;
    p.pump();
    let read = p.agent(1, AgentOp::UserContext)?;
    assert_eq!(
        read["message_feedback"]["items"],
        json!([{"message_id":mid,"read":"👀"}])
    );
    for (value, emoji) in [(ThumbsUp, "👍"), (Hundred, "💯"), (Check, "✅")] {
        let previous = owner(&mut p, 0, Action::Revision)?;
        let receipt = owner(&mut p, 0, react(Some(value)))?;
        let revision = owner(&mut p, 0, Action::Revision)?;
        assert_eq!(receipt["change"]["before"], previous["reaction_revision"]);
        assert_eq!(receipt["change"]["after"], revision["reaction_revision"]);
        owner(&mut p, 0, react(Some(value)))?;
        assert_eq!(owner(&mut p, 0, Action::Revision)?, revision);
        p.pump();
        let context = p.agent(1, AgentOp::UserContext)?;
        assert_eq!(context["message_feedback"]["reply_expected"], false);
        assert_eq!(
            context["message_feedback"]["items"],
            json!([{"message_id":mid,"read":"👀","reaction":emoji}])
        );
        assert_eq!(context["pending"], before["pending"]);
        assert_eq!(
            p.agent(1, AgentOp::Identity)?["user_inbox"]["message_feedback"],
            context["message_feedback"]
        );
        assert!(
            p.agent(0, AgentOp::UserContext)?
                .get("message_feedback")
                .is_none()
        );
        for (i, initial) in sequences.iter().enumerate() {
            assert_eq!(p.agent(i, AgentOp::WakePending)?["pending"], json!([]));
            assert_eq!(p.agent(i, AgentOp::Inbox)?, json!([]));
            let all = list(&mut p, i)?;
            assert_eq!(all.as_array().unwrap().len(), 1);
            assert_eq!(&all[0]["seq"], initial);
            assert_eq!(all[0]["reaction"], emoji);
            assert_eq!(all[0]["handled"], false);
            assert_eq!(all[0]["needs_input"], true);
            assert!(all[0]["resolution"].is_null());
            assert_eq!(owner(&mut p, i, Action::Overview)?["pending"], 1);
        }
    }
    owner(
        &mut p,
        1,
        Action::Handle {
            message_id: mid.clone(),
            handled: true,
        },
    )?;
    owner(
        &mut p,
        1,
        Action::Unread {
            message_id: mid.clone(),
        },
    )?;
    p.pump();
    let unread = p.agent(1, AgentOp::UserContext)?;
    assert_eq!(
        unread["message_feedback"]["items"],
        json!([{"message_id":mid,"reaction":"✅"}])
    );
    assert!(unread.get("pending").is_none());
    owner(&mut p, 0, react(None))?;
    p.pump();
    assert!(
        p.agent(1, AgentOp::UserContext)?
            .get("message_feedback")
            .is_none()
    );
    let done = list(&mut p, 1)?;
    assert_eq!(done[0]["handled"], true);
    assert_eq!(done[0]["read"], false);
    assert!(done[0].get("reaction").is_none());
    Ok(())
}

#[tokio::test]
async fn human_reactions_replay_after_upgrade_and_reject_invalid_targets() -> Result<()> {
    use gent_protocol::inbox::Reaction::ThumbsUp;
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["General"])?;
    p.pump();
    let msg = p.agent(1, post(false))?;
    let mid = msg["message_id"].as_str().unwrap().to_owned();
    p.pump();
    let before = owner(&mut p, 0, Action::Revision)?;
    let scope = before["inbox"].as_str().unwrap().to_owned();
    let react = |inbox: &str, id: &str| Action::React {
        inbox: inbox.into(),
        message_id: id.into(),
        reaction: Some(ThumbsUp),
    };
    for invalid in ["👀", "ok", "✅ proceed"] {
        assert!(
            serde_json::from_value::<Action>(
                json!({"kind":"react","inbox":scope,"message_id":mid,"reaction":invalid})
            )
            .is_err()
        );
    }
    assert!(owner(&mut p, 0, react("different", &mid)).is_err());
    assert!(owner(&mut p, 0, react(&scope, &Uuid::new_v4().to_string())).is_err());
    for store in &p.stores {
        store.db.execute("UPDATE wire_peers SET version=29", [])?;
    }
    owner(&mut p, 0, react(&scope, &mid))?;
    p.pump();
    let after = owner(&mut p, 0, Action::Revision)?;
    assert_eq!(before["revision"], after["revision"]);
    assert_eq!(before["handling_revision"], after["handling_revision"]);
    assert_ne!(before["reaction_revision"], after["reaction_revision"]);
    assert!(list(&mut p, 1)?[0].get("reaction").is_none());
    renew(&mut p)?;
    assert_eq!(list(&mut p, 1)?[0]["reaction"], "👍");
    // A removal made on the upgraded peer survives restart before delivery.
    owner(
        &mut p,
        1,
        Action::React {
            inbox: scope.clone(),
            message_id: mid.clone(),
            reaction: None,
        },
    )?;
    p.reopen(1);
    p.pump();
    assert!(list(&mut p, 0)?[0].get("reaction").is_none());
    owner(&mut p, 0, react(&scope, &mid))?;
    let reply = owner(
        &mut p,
        0,
        Action::Reply {
            request_id: Uuid::now_v7().to_string(),
            message_id: mid.clone(),
            text: "Thanks".into(),
            answers: BTreeMap::new(),
            files: BTreeMap::new(),
            attachments: vec![],
        },
    )?;
    assert!(
        owner(
            &mut p,
            0,
            react(&scope, reply["message_id"].as_str().unwrap())
        )
        .is_err()
    );
    owner(
        &mut p,
        0,
        Action::DeleteMessages {
            inbox: scope.clone(),
            message_ids: vec![mid.clone()],
        },
    )?;
    assert!(owner(&mut p, 0, react(&scope, &mid)).is_err());
    p.pump();
    assert!(
        p.agent(1, AgentOp::UserContext)?
            .get("message_feedback")
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn handling_commits_after_admission_and_before_direct_delivery() -> Result<()> {
    use crate::sync::{direct::session::Prepared, test_http};
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };
    let mut pair = cluster().await?;
    enroll(&mut pair, 1, &["General"])?;
    pair.pump();
    let sent = pair.agent(1, post(true))?;
    pair.pump();
    let home = pair.homes[0].path();
    let owner = config::read_private(&home.join("owner.key"))?;
    let mark = || Request::Owner {
        credential: owner.clone(),
        action: OwnerOp::HumanInbox {
            action: Box::new(Action::Handle {
                message_id: sent["message_id"].as_str().unwrap().into(),
                handled: true,
            }),
        },
    };
    let health = pair.stores[0].sync_health.clone();
    let stores = pair.stores.map(|store| Arc::new(Mutex::new(store)));
    let [sender, _receiver] = direct_tests::connect(&stores).await?;
    let stream = stores[0]
        .lock()
        .unwrap()
        .data_streams()?
        .into_iter()
        .find(|s| s.outgoing)
        .unwrap();
    let pending = |i: usize| -> Result<Value> {
        let mut store = stores[i].lock().unwrap();
        let receipt = store.execute(Request::Owner {
            credential: config::read_private(&pair.homes[i].path().join("owner.key"))?,
            action: OwnerOp::HumanInbox {
                action: Box::new(Action::Overview),
            },
        })?;
        Ok(receipt["pending"].clone())
    };
    let allow = (204, vec![], "X-Gent-Suspension: 1\r\n");
    let (relay, calls) =
        test_http::service(vec![(403, vec![], ""), allow.clone(), allow.clone()]).await;
    let (peer, incoming) = test_http::service(vec![allow]).await;
    stores[0].lock().unwrap().transport_relay = Some(relay);
    stores[1].lock().unwrap().transport_relay = Some(peer);
    let rpc = |request| rpc_fixture::call(home, stores[0].clone(), request);
    assert!(rpc(mark()).await.unwrap_err().to_string().contains("403"));
    assert_eq!(pending(0)?, 1);
    let start = Instant::now();
    let receipt = rpc(mark()).await?;
    let saved = start.elapsed();
    assert_eq!(receipt["handled"], true);
    assert_eq!(pending(0)?, 0);
    assert_eq!(pending(1)?, 1);
    let transfer = Instant::now();
    sender
        .transfer(
            stores[0].clone(),
            &stream,
            &health,
            &mut Prepared::default(),
        )
        .await
        .context("no direct route")??
        .context("no receipt")?;
    let delivered = transfer.elapsed();
    assert_eq!(pending(1)?, 0);
    eprintln!(
        "Handled over loopback with fixture admission: RPC {saved:?}, QUIC delivery {delivered:?}"
    );
    let calls = tokio::time::timeout(Duration::from_secs(3), calls).await??;
    assert!(
        calls[..2]
            .iter()
            .all(|(head, _)| head.starts_with("GET /v1/configuration/admission/self "))
    );
    let received = tokio::time::timeout(Duration::from_secs(3), incoming).await??;
    for call in [&calls[2], &received[0]] {
        assert!(call.0.starts_with("GET /v1/configuration/admission "));
    }
    Ok(())
}

#[tokio::test]
async fn human_handling_is_independent_and_replays_after_upgrade() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["General"])?;
    p.pump();
    let sent = p.agent(1, post(true))?;
    let id = sent["message_id"].as_str().unwrap().to_owned();
    p.pump();
    let mark = |handled| Action::Handle {
        message_id: id.clone(),
        handled,
    };
    let group = |handled| {
        Action::Activity(gent_protocol::inbox::Activity {
            handled: Some(handled),
            ..Default::default()
        })
    };
    let revision = owner(&mut p, 0, Action::Revision)?;
    for store in &p.stores {
        store.db.execute("UPDATE wire_peers SET version=26", [])?;
    }
    let receipt = owner(&mut p, 0, mark(true))?;
    let changed = owner(&mut p, 0, Action::Revision)?;
    assert_eq!(
        receipt["change"],
        json!({"inbox":revision["inbox"],
        "before":revision["handling_revision"],"after":changed["handling_revision"]})
    );
    p.pump();
    assert_eq!(revision["revision"], changed["revision"]);
    assert_ne!(revision["handling_revision"], changed["handling_revision"]);
    assert_eq!(owner(&mut p, 0, Action::Overview)?["pending"], 0);
    assert_eq!(owner(&mut p, 1, Action::Overview)?["pending"], 1);
    renew(&mut p)?;
    for i in 0..2 {
        let overview = owner(&mut p, i, Action::Overview)?;
        assert_eq!(overview["unread"], 1);
        assert_eq!(overview["pending"], 0);
        assert_eq!(owner(&mut p, i, group(false))?["messages"], json!([]));
        let done = owner(&mut p, i, group(true))?;
        assert_eq!(done["messages"][0]["id"], id);
        assert_eq!(done["messages"][0]["handled"], true);
        assert_eq!(done["messages"][0]["notify"], false);
        assert!(done["messages"][0]["resolution"].is_null());
    }
    assert!(p.agent(1, AgentOp::UserContext)?.get("pending").is_none());
    let follow_up = owner(&mut p, 1, mark(false))?;
    assert_eq!(
        owner(&mut p, 1, Action::Overview)?["handling_revision"],
        follow_up["change"]["after"]
    );
    assert_eq!(owner(&mut p, 0, Action::Overview)?["pending"], 0);
    p.pump();
    assert_eq!(owner(&mut p, 0, group(false))?["messages"][0]["id"], id);
    assert!(p.agent(1, AgentOp::UserContext)?["pending"].is_array());
    p.agent(
        1,
        AgentOp::UserResolve {
            message_id: id.clone(),
            withdraw: false,
        },
    )?;
    p.pump();
    assert_eq!(owner(&mut p, 0, group(true))?["messages"][0]["id"], id);
    owner(&mut p, 0, mark(false))?;
    let reopened = owner(&mut p, 0, group(false))?;
    assert_eq!(reopened["messages"][0]["resolution"], "answered_in_chat");
    let reply = |answers| Action::Reply {
        request_id: Uuid::now_v7().to_string(),
        message_id: id.clone(),
        text: "Follow-up".into(),
        answers,
        files: BTreeMap::new(),
        attachments: vec![],
    };
    assert!(
        owner(
            &mut p,
            0,
            reply(BTreeMap::from([("go".into(), json!(true))]))
        )
        .is_err()
    );
    owner(&mut p, 0, reply(BTreeMap::new()))?;
    p.pump();
    assert_eq!(owner(&mut p, 1, group(true))?["messages"][0]["id"], id);
    assert_eq!(owner(&mut p, 1, Action::Overview)?["pending"], 0);
    Ok(())
}

#[tokio::test]
async fn human_thread_roots_count_replies_and_preserve_nested_questions() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["General"])?;
    p.pump();
    let id = |v: Value| v["message_id"].as_str().unwrap().to_owned();
    let root = id(p.agent(1, post(false))?);
    let other = id(p.agent(1, post(false))?);
    p.pump();
    let parent = id(owner(
        &mut p,
        0,
        Action::Reply {
            request_id: Uuid::now_v7().to_string(),
            message_id: root.clone(),
            text: "Details?".into(),
            answers: BTreeMap::new(),
            files: BTreeMap::new(),
            attachments: vec![],
        },
    )?);
    p.pump();
    let mut nested = post(true);
    if let AgentOp::UserPost { reply_to, text, .. } = &mut nested {
        *reply_to = Some(parent.clone());
        *text = "Nested question".into();
    }
    let child = id(p.agent(1, nested)?);
    p.pump();
    let timeline = || Action::Activity(Default::default());
    let inline = owner(&mut p, 0, timeline())?;
    let rows = inline["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["id"], child);
    assert_eq!(rows[0]["parent"]["id"], parent);
    assert_eq!(rows[0]["parent"]["seq"], rows[1]["seq"]);
    assert_eq!(rows[0]["parent"]["user"], true);
    assert_eq!(rows[0]["parent"]["text"], "Details?");
    assert_eq!(rows[1]["parent"]["id"], root);
    assert_eq!(rows[2]["id"], other);
    assert!(rows[3].get("parent").is_none());
    owner(
        &mut p,
        0,
        Action::Tag {
            name: "alerts".into(),
            settings: Tag::default(),
        },
    )?;
    owner(
        &mut p,
        0,
        Action::Retag {
            message_id: root.clone(),
            tags: vec!["alerts".into()],
        },
    )?;
    let room = owner(
        &mut p,
        0,
        Action::Activity(gent_protocol::inbox::Activity {
            tag: Some("alerts".into()),
            ..Default::default()
        }),
    )?;
    let ids: Vec<_> = room["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["id"])
        .collect();
    assert_eq!(ids, [&child, &parent, &root]);
    let roots = || {
        Action::Activity(gent_protocol::inbox::Activity {
            roots: true,
            ..Default::default()
        })
    };
    let page = owner(&mut p, 0, roots())?;
    let messages = &page["messages"];
    assert_eq!(messages.as_array().unwrap().len(), 2);
    // The wire pages are newest first. Replying leaves the older root in
    // place even when it falls on the other side of a page cursor.
    assert_eq!(messages[0]["id"], other);
    assert_eq!(messages[1]["id"], root);
    assert_eq!(messages[1]["reply_count"], 2);
    assert_eq!(messages[1]["unread_replies"], 1);
    assert!(messages[1]["reply_to"].is_null());
    let earlier = gent_protocol::inbox::Activity {
        after: messages[0]["seq"].as_i64(),
        roots: true,
        ..Default::default()
    };
    assert_eq!(
        owner(&mut p, 0, Action::Activity(earlier))?["messages"],
        json!([messages[1]])
    );
    for query in [
        gent_protocol::inbox::Activity {
            handled: Some(false),
            ..Default::default()
        },
        gent_protocol::inbox::Activity {
            search: "nested".into(),
            ..Default::default()
        },
    ] {
        let result = owner(&mut p, 0, Action::Activity(query))?;
        assert_eq!(result["messages"].as_array().unwrap().len(), 1);
        let question = &result["messages"][0];
        assert_eq!(question["id"], child);
        assert_eq!(question["thread"], root);
        assert_eq!(question["reply_to"], parent);
        assert_eq!(question["parent"], rows[0]["parent"]);
    }
    assert!(
        owner(
            &mut p,
            0,
            Action::Handle {
                message_id: root.clone(),
                handled: true
            }
        )
        .is_err()
    );
    owner(&mut p, 0, Action::Read { message_id: child })?;
    assert_eq!(
        owner(&mut p, 0, roots())?["messages"][1]["unread_replies"],
        0
    );
    let inbox = owner(&mut p, 0, Action::Revision)?["inbox"]
        .as_str()
        .unwrap()
        .to_owned();
    owner(
        &mut p,
        0,
        Action::DeleteMessages {
            inbox,
            message_ids: vec![root.clone()],
        },
    )?;
    let page = owner(&mut p, 0, roots())?;
    assert_eq!(page["messages"][0]["id"], parent);
    assert_eq!(page["messages"][0]["thread"], root);
    assert_eq!(page["messages"][0]["reply_count"], 1);
    let surviving = owner(&mut p, 0, timeline())?;
    assert_eq!(surviving["messages"][1]["id"], parent);
    assert_eq!(surviving["messages"][1]["parent"], Value::Null);
    Ok(())
}

#[path = "secret_receipt_tests.rs"]
mod secret_receipt_tests;

fn repair_delivery(store: &Store, age: i64) -> Result<bool> {
    let tx = store.db.unchecked_transaction()?;
    let mut session = store.network_session(&tx, store.identity.state(&tx)?);
    session.timestamp += age;
    let changed = session.repair_inbox_delivery(&mut Default::default())?;
    tx.commit()?;
    Ok(changed)
}

#[tokio::test]
async fn human_delivery_repair_reuses_one_message_and_separates_node_from_chat() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["general"])?;
    p.pump();
    let question = p.agent(1, post(true))?;
    p.pump();
    let reply = Action::Reply {
        message_id: question["message_id"].as_str().unwrap().into(),
        request_id: Uuid::now_v7().to_string(),
        text: "Retry once".into(),
        answers: BTreeMap::new(),
        files: BTreeMap::new(),
        attachments: vec![],
    };
    let sent = owner(&mut p, 0, reply.clone())?;
    let mid = sent["message_id"].as_str().unwrap();
    // A lost data event with a surviving Inbox copy cannot produce an
    // arrival marker. Simulate the sender having retired that event.
    assert!(!repair_delivery(&p.stores[0], 61)?);
    assert_eq!(
        p.stores[0].db.execute(
            "INSERT INTO network_sent(id,traffic,retire_after)
             SELECT id,traffic,retire_after FROM network_events WHERE subject=?1",
            [mid],
        )?,
        1
    );
    assert_eq!(
        p.stores[0]
            .db
            .execute("DELETE FROM network_events WHERE subject=?1", [mid])?,
        1
    );
    p.pump();
    assert!(!repair_delivery(&p.stores[1], 0)?);
    assert_eq!(list(&mut p, 1)?[0]["delivery"], "pending");
    assert!(!repair_delivery(&p.stores[0], 0)?);
    assert!(repair_delivery(&p.stores[0], 61)?);
    assert!(!repair_delivery(&p.stores[0], 61)?);
    p.pump();
    p.reopen(0);
    assert!(!repair_delivery(&p.stores[0], 61)?);
    assert!(repair_delivery(&p.stores[1], 0)?);
    p.pump();
    for i in 0..2 {
        assert_eq!(list(&mut p, i)?[0]["delivery"], "at_node");
        assert!(!repair_delivery(&p.stores[i], 61)?);
    }
    let inbox = p.agent(1, AgentOp::Inbox)?;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], mid);
    assert_eq!(owner(&mut p, 0, reply)?["message_id"], mid);
    p.agent(
        1,
        AgentOp::Ack {
            message_id: mid.into(),
        },
    )?;
    p.pump();
    assert_eq!(list(&mut p, 0)?[0]["delivery"], "delivered");
    // Rebuild a missing projection from the exact retained ACK.
    p.stores[0].db.execute(
        "DELETE FROM human_items WHERE k=?1",
        [format!("received/{mid}")],
    )?;
    assert!(repair_delivery(&p.stores[0], 0)?);
    assert_eq!(list(&mut p, 0)?[0]["delivery"], "delivered");
    assert!(!repair_delivery(&p.stores[0], 0)?);
    Ok(())
}

#[tokio::test]
async fn human_delivery_repair_racing_a_late_receipt_keeps_one_copy() -> Result<()> {
    let mut p = cluster().await?;
    enroll(&mut p, 1, &["general"])?;
    p.pump();
    let question = p.agent(1, post(false))?;
    p.pump();
    let sent = owner(
        &mut p,
        0,
        Action::Reply {
            message_id: question["message_id"].as_str().unwrap().into(),
            request_id: Uuid::now_v7().to_string(),
            text: "Only once".into(),
            answers: BTreeMap::new(),
            files: BTreeMap::new(),
            attachments: vec![],
        },
    )?;
    p.pump();
    // Both events reach the recipient before maintenance publishes arrival.
    assert!(repair_delivery(&p.stores[0], 61)?);
    p.pump();
    p.reopen(1);
    assert!(repair_delivery(&p.stores[1], 0)?);
    p.pump();
    assert_eq!(list(&mut p, 0)?[0]["delivery"], "at_node");
    let inbox = p.agent(1, AgentOp::Inbox)?;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], sent["message_id"]);
    Ok(())
}
