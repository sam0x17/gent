use super::*;

// Only the unpaired proposal immediately before the native checkpoint can be
// explained by compaction. Keep the original delivery and goal failure on disk.
fn checkpoint(thread: &str, turn: &Value, case: &str) -> Vec<Value> {
    let id = &turn["id"];
    let start = (turn["startedAt"].as_i64().unwrap() + 2) * 1000;
    let end = start + 500;
    let proposed = match case {
        "before window" => start - 1,
        "after window" => end + 1,
        _ => start + 250,
    };
    let mut proposal = response(
        json!({"type":"custom_tool_call","id":"proposal","call_id":"exec",
        "name":"exec","status":"completed","internal_chat_message_metadata_passthrough":{
            "turn_id":id,"create_time":proposed as f64 / 1000.0}}),
    );
    let mut usage = json!({"type":"token_usage_record","payload":{
        "thread_id":thread,"turn_id":id,"root_turn_id":id}});
    let mut counter = event(json!({"type":"token_count","turn_id":id,"thread_id":thread}));
    let mut compacted = json!({"type":"compacted","payload":{"replacement_history":[],
        "resume_metadata":{"last_started_turn_id":id,"turn_attribution":{
            "turn_id":id,"root_turn_id":id,"turn_trigger":"user"}}}});
    let mut context = json!({"type":"turn_context","payload":{"turn_id":id,"root_turn_id":id}});
    let mut receipt = event(
        json!({"type":"item_completed","thread_id":thread,"turn_id":id,
        "started_at_ms":start,"completed_at_ms":end,"item":{"type":"ContextCompaction","id":"compact"}}),
    );
    let foreign = json!(Uuid::new_v4());
    match case {
        "malformed checkpoint" => compacted["payload"]["resume_metadata"] = Value::Null,
        "foreign checkpoint root" => {
            compacted["payload"]["resume_metadata"]["turn_attribution"]["root_turn_id"] = foreign;
        }
        "foreign turn context" => context["payload"]["turn_id"] = foreign,
        "foreign receipt" => receipt["payload"]["thread_id"] = foreign,
        "unscoped usage" => {
            usage["payload"].as_object_mut().unwrap().remove("turn_id");
        }
        "foreign usage root" => usage["payload"]["root_turn_id"] = foreign,
        "foreign counter" => counter["payload"]["thread_id"] = foreign,
        "proposal carries goal decision" => {
            proposal["payload"]["internal_chat_message_metadata_passthrough"]["executed_tool_calls"] =
                json!([{"name":"functions.update_goal"}]);
        }
        _ => {}
    }
    let mut rows = vec![proposal];
    if case == "nonadjacent proposal" {
        rows.push(response(json!({"type":"reasoning"})));
    }
    rows.extend([
        usage,
        counter,
        compacted,
        json!({"type":"world_state","payload":{"full":true}}),
        context,
        event(json!({"type":"thread_settings_applied","thread_id":thread})),
        receipt,
    ]);
    rows
}

#[tokio::test]
async fn completed_direct_delivery_compaction_requires_checkpoint_and_journal() -> Result<()> {
    let node = Node::start().await?;
    for case in [
        "verified",
        "malformed checkpoint",
        "foreign checkpoint root",
        "foreign turn context",
        "foreign receipt",
        "unscoped usage",
        "foreign usage root",
        "foreign counter",
        "proposal carries goal decision",
        "explicit pause",
        "before window",
        "after window",
        "nonadjacent proposal",
        "missing journal",
        "missing native receipt",
    ] {
        let thread = Uuid::now_v7().to_string();
        let blocked_at = gent_daemon::store::now() - 90;
        let mut read = Read::new(&thread);
        read.meta["status"]["type"] = json!("idle");
        read.goal["createdAt"] = json!(blocked_at - 100);
        read.goal["updatedAt"] = json!(blocked_at);
        read.goal["status"] = json!("blocked");
        let failed = failure(&read, blocked_at - 30, blocked_at, "input[0].tools[1].type");
        let delivery = completed(blocked_at + 15, blocked_at + 25);
        let client = Uuid::new_v4();
        let mut rows = vec![
            json!({"type":"session_meta","payload":{"id":thread}}),
            start(&failed, json!("goal")),
            terminal(&failed),
        ];
        let mut opener = admission(&thread, &delivery, json!("user"), client, RELAY);
        if case == "missing native receipt" {
            opener.pop();
        }
        rows.extend(opener);
        rows.extend(checkpoint(&thread, &delivery, case));
        if case == "explicit pause" {
            let mut paused = read.goal.clone();
            paused["status"] = json!("paused");
            paused["updatedAt"] = delivery["completedAt"].clone();
            rows.push(event(
                json!({"type":"thread_goal_updated","threadId":thread,"goal":paused}),
            ));
        }
        rows.push(success(&delivery));
        let path = node.root.path().join(format!("rollout-{thread}.jsonl"));
        let mut file = std::io::BufWriter::new(std::fs::File::create(&path)?);
        for row in rows {
            writeln!(file, "{row}")?;
        }
        file.flush()?;
        read.meta["path"] = json!(path);
        read.older_turns.push(failed.clone());
        read.turn = delivery.clone();
        let host = host(&thread, read.clone(), read, false);
        let (_binding, registry, registered) = node.register(&host.path, &thread).await?;
        if case != "missing journal" {
            journal(&node, &registered, &thread, &delivery, client, "")?;
        }
        for _ in 0..2 {
            sweep(&node.home, &registry, &mut None, Sweep::WakeAndGoals).await?;
        }

        let expected = usize::from(case == "verified");
        let resumes = host
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["method"] == "thread/goal/set")
            .count();
        assert_eq!(resumes, expected, "{case}");
        assert_eq!(node.notices(&registered).await?, expected, "{case}");
        let db = rusqlite::Connection::open(node.home.join("state.sqlite3"))?;
        let mut attempts =
            db.prepare("SELECT turn, submitted FROM babysitter_attempts WHERE agent = ?1")?;
        let claimed: Vec<(String, bool)> = attempts
            .query_map([&registered], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if case == "verified" {
            assert_eq!(claimed, [(failed["id"].as_str().unwrap().to_owned(), true)]);
        } else {
            assert!(claimed.is_empty(), "{case}");
        }
    }
    Ok(())
}
