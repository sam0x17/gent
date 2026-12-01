use super::*;

#[tokio::test]
async fn polling_targets_receive_per_message_reply_instructions_on_direct_and_hosted_mcp() {
    use crate::gateway::access::AccessRoute;
    for route in [AccessRoute::Direct, AccessRoute::Hosted] {
        let f = Fixture::new();
        let daemon = Daemon::start(&f.home).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let origin = format!("http://{host}");
        let mut registry = Registry::open(&f.home).unwrap();
        registry.access = route;
        let metadata = crate::gateway::metadata::runtime::Runtime::new(
            registry.clone(),
            format!("{origin}/mcp"),
            &[],
        )
        .await
        .unwrap();
        let server =
            Running::start_with_registry(&f.home, listener, origin, host, None, metadata, registry)
                .await;
        let http = client();
        let call = |chat, tool, args| server.call(&http, &f.token, chat, tool, args);
        let read = |tool: &str| {
            let params = json!({"name":tool,"arguments":{},"_meta":{"test/conversation":"target"}});
            server.rpc(&http, &f.token, "tools/call", params)
        };
        call(
            "caller",
            "gent_register",
            json!({"name":"caller","provider":"web"}),
        )
        .await;
        let target = call(
            "target",
            "gent_register",
            json!({"name":"target","provider":"web"}),
        )
        .await;
        assert_eq!(target["access_route"]["mode"], route.summary()["mode"]);
        assert_eq!(
            read("gent_inbox").await["result"]["content"],
            json!([{"type":"text","text":"[]"}])
        );
        let id = &target["agent"]["id"];
        let notify = call(
            "caller",
            "gent_send_non_blocking",
            json!({"recipient":id,"request_id":request_id(),"text":"FYI"}),
        )
        .await;
        let attachment = call(
            "caller",
            "gent_relay_attach",
            json!({"target":id,"request_id":request_id()}),
        )
        .await;
        let sent = call("caller", "gent_relay_send_non_blocking", json!({"attachment_id":attachment["attachment"]["id"],"request_id":request_id(),"text":"Please review"})).await;
        let turn = sent["turn_id"].as_str().unwrap();
        let notify = notify["message_id"].as_str().unwrap();
        for tool in ["gent_inbox", "gent_relay_next"] {
            let result = read(tool).await;
            let blocks = result["result"]["content"].as_array().unwrap();
            let data: Value = serde_json::from_str(blocks[0]["text"].as_str().unwrap()).unwrap();
            if tool == "gent_inbox" {
                assert_eq!(data[0]["id"], notify);
                assert_eq!(data[1]["id"], turn);
                assert!(blocks[1]["text"].as_str().unwrap().contains(&format!(
                    "If you respond, you must call gent_reply with message_id {notify}"
                )));
            } else {
                assert_eq!(data["request"]["id"], turn);
            }
            let hint = blocks.last().unwrap()["text"].as_str().unwrap();
            assert!(hint.contains(&format!(
                "must call gent_relay_respond with turn_id {turn} and outcome complete"
            )));
            assert!(hint.contains("A reply only in this chat is insufficient."));
        }
        call(
            "caller",
            "gent_relay_cancel",
            json!({"turn_id":turn,"request_id":request_id()}),
        )
        .await;
        for tool in ["gent_inbox", "gent_relay_next"] {
            let result = read(tool).await;
            let blocks = result["result"]["content"].as_array().unwrap();
            let hints = &blocks[1..];
            assert!(hints.iter().any(|b| {
                b["text"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("turn_id {turn} and outcome cancelled"))
            }));
            assert!(
                !hints
                    .iter()
                    .any(|b| b["text"].as_str().unwrap().contains("outcome complete"))
            );
        }
        call("target", "gent_relay_respond", json!({"turn_id":turn,"request_id":request_id(),"outcome":"cancelled","text":"Stopped."})).await;
        assert_eq!(
            read("gent_relay_next").await["result"]["content"],
            json!([{"type":"text","text":"null"}])
        );
        server.close().await;
        daemon.close(&f.home).await;
    }
}

#[tokio::test]
async fn mcp_send_waits_for_the_answer_and_non_blocking_send_returns_without_one() {
    let f = Fixture::new();
    let daemon = Daemon::start(&f.home).await;
    let server = f.start().await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    let a = server
        .call(
            &client,
            &f.token,
            "caller",
            "gent_register",
            json!({"name":"caller","provider":"web"}),
        )
        .await;
    let b = server
        .call(
            &client,
            &f.token,
            "target",
            "gent_register",
            json!({"name":"target","provider":"native"}),
        )
        .await;
    let arguments = json!({"recipient":b["agent"]["id"],"request_id":request_id(),"text":"hello"});
    let sending = server.call(&client, &f.token, "caller", "gent_send", arguments.clone());
    let answering = async {
        let message = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let inbox = server
                    .call(&client, &f.token, "target", "gent_inbox", json!({}))
                    .await;
                if let Some(message) = inbox.as_array().unwrap().first() {
                    break message.clone();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(message["sender"], a["agent"]["id"]);
        assert_eq!(message["relay"]["kind"], "request");
        for tool in ["gent_inbox", "gent_relay_next"] {
            let raw = server
                .rpc(
                    &client,
                    &f.token,
                    "tools/call",
                    json!({"name":tool,"arguments":{},"_meta":{"test/conversation":"target"}}),
                )
                .await;
            let id = message["id"].as_str().unwrap();
            assert!(
                raw["result"]["content"][1]["text"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("must call gent_reply with message_id {id}"))
            );
        }
        server
            .call(
                &client,
                &f.token,
                "target",
                "gent_ack",
                json!({"message_id":message["id"]}),
            )
            .await;
        // A receipt must not release the waiting call before the actual answer.
        tokio::time::sleep(Duration::from_millis(250)).await;
        server
            .call(
                &client,
                &f.token,
                "target",
                "gent_reply",
                json!({
                    "message_id":message["id"],"request_id":request_id(),"text":"Hello back",
                }),
            )
            .await
    };
    let started = std::time::Instant::now();
    let (response, answer) = tokio::join!(sending, answering);
    assert!(started.elapsed() >= Duration::from_millis(250));
    assert_eq!(response["state"], "completed");
    assert_eq!(response["responses"][0]["text"], "Hello back");
    assert_eq!(response["final_message_id"], answer["message_id"]);
    let duplicate = server
        .call(&client, &f.token, "caller", "gent_send", arguments)
        .await;
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["message_id"], response["message_id"]);
    let recovered = server
        .call(
            &client,
            &f.token,
            "caller",
            "gent_wait",
            json!({
                "message_id":response["message_id"],"wait_seconds":0,
            }),
        )
        .await;
    assert_eq!(recovered["state"], "completed");
    let sent = tokio::time::timeout(
        Duration::from_secs(5),
        server.call(
            &client,
            &f.token,
            "caller",
            "gent_send_non_blocking",
            json!({
                "recipient":b["agent"]["id"],"request_id":request_id(),"text":"FYI only",
            }),
        ),
    )
    .await
    .unwrap();
    assert!(sent["message_id"].is_string());
    let inbox = server
        .call(&client, &f.token, "target", "gent_inbox", json!({}))
        .await;
    assert!(
        inbox
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"] == "FYI only" && m["relay"].is_null())
    );
    // The host's bounded call duration is a continuation, not a lost request
    // or a demand for another user prompt. A later call retrieves this same ID.
    let pending = server
        .call(
            &client,
            &f.token,
            "caller",
            "gent_send",
            json!({
                "recipient":b["agent"]["id"],"request_id":request_id(),"text":"A slower question",
            }),
        )
        .await;
    assert_eq!(pending["state"], "pending");
    assert_eq!(pending["next_action"]["tool"], "gent_wait");
    assert_eq!(
        pending["next_action"]["arguments"],
        json!({"message_id":pending["message_id"]})
    );
    let waiting = server.call(
        &client,
        &f.token,
        "caller",
        "gent_wait",
        pending["next_action"]["arguments"].clone(),
    );
    let answer = server.call(
        &client,
        &f.token,
        "target",
        "gent_reply",
        json!({
            "message_id":pending["message_id"],"request_id":request_id(),"text":"Later answer",
        }),
    );
    let (completed, _) = tokio::join!(waiting, answer);
    assert_eq!(completed["state"], "completed");
    assert_eq!(completed["responses"][0]["text"], "Later answer");
    assert_eq!(completed["request_acknowledged"], false);
    assert_eq!(completed["intake_evidence"], "target_responded");
    let status = server
        .call(
            &client,
            &f.token,
            "caller",
            "gent_relay_turn_status",
            json!({"turn_id":pending["message_id"]}),
        )
        .await;
    assert_eq!(status["responses"], completed["responses"]);
    assert_eq!(status["responses"][0]["acknowledged"], false);
    let inbox = server
        .call(&client, &f.token, "caller", "gent_inbox", json!({}))
        .await;
    assert!(
        inbox
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == status["final_message_id"])
    );
    server.close().await;
    daemon.close(&f.home).await;
}
