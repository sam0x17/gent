use super::*;

const REQUIRED: &str =
    "This message expects a reply. You must use Gent to reply to this message directly.";
const OPTIONAL: &str = "This message does not require a reply. If you reply, you must use Gent to reply to this message directly.";

fn assert_hint(block: &Value, lead: &str, action: &str) {
    assert_eq!(block["type"], "text");
    let text = block["text"].as_str().unwrap();
    let expected = format!(
        "{lead} {action} Put your answer in the Gent tool call. A reply in this chat alone is insufficient."
    );
    assert!(text.starts_with(&expected), "{text}");
}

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
        let read = |chat: &str, tool: &str| {
            let params = json!({"name":tool,"arguments":{},"_meta":{"test/conversation":chat}});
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
            read("target", "gent_inbox").await["result"]["content"],
            json!([{"type":"text","text":"[]"}])
        );
        let id = &target["agent"]["id"];
        let files = json!([{"name":"preview.png","media_type":"image/png",
            "data_base64":"iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR4nGP4z/AfK2IYWhIA0ad/gXfwoGMAAAAASUVORK5CYII="}]);
        let notify = call(
            "caller",
            "gent_send_non_blocking",
            json!({
                "recipient":id,"request_id":request_id(),"text":"FYI","files":files
            }),
        )
        .await;
        let notify = notify["message_id"].as_str().unwrap();
        let attachment = call(
            "caller",
            "gent_relay_attach",
            json!({"target":id,"request_id":request_id()}),
        )
        .await;
        for tool in ["gent_send", "gent_relay_send"] {
            let isolated = tool == "gent_send";
            let mut args = json!({"request_id":request_id(),"text":"Please review"});
            if isolated {
                args["recipient"] = id.clone();
            } else {
                args["attachment_id"] = attachment["attachment"]["id"].clone();
            }
            let sending = call("caller", tool, args);
            let answer = "  Résumé\nline two  \n";
            let answering = async {
                let turn = tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let head = call("target", "gent_relay_next", json!({})).await;
                        if let Some(id) = head["request"]["id"].as_str() {
                            break id.to_owned();
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap();
                let action = if isolated {
                    format!("Call gent_reply with message_id {turn}.")
                } else {
                    format!("Call gent_relay_respond with turn_id {turn} and outcome complete.")
                };
                for poll in ["gent_inbox", "gent_relay_next"] {
                    let result = read("target", poll).await;
                    let blocks = result["result"]["content"].as_array().unwrap();
                    let data: Value =
                        serde_json::from_str(blocks[0]["text"].as_str().unwrap()).unwrap();
                    assert_hint(&blocks[1], REQUIRED, &action);
                    if poll == "gent_inbox" {
                        // A required action leads the reminders, even when an older
                        // image-bearing notification comes first in the JSON.
                        assert_eq!(data[0]["id"], notify);
                        assert_eq!(data[1]["id"], turn);
                        assert_hint(
                            &blocks[2],
                            OPTIONAL,
                            &format!("To reply, call gent_reply with message_id {notify}."),
                        );
                        assert_eq!(blocks[3]["type"], "image");
                        assert_eq!(blocks[3]["data"], files[0]["data_base64"]);
                    } else {
                        assert_eq!(data["request"]["id"], turn);
                    }
                }
                if isolated {
                    call("target", "gent_reply", json!({"message_id":turn,"request_id":request_id(),"text":answer,"files":files})).await
                } else {
                    let marker = call(
                        "caller",
                        "gent_relay_cancel",
                        json!({"turn_id":turn,"request_id":request_id()}),
                    )
                    .await;
                    let cancelled = format!(
                        "After handling the cancellation, call gent_relay_respond with turn_id {turn} and outcome cancelled."
                    );
                    for poll in ["gent_inbox", "gent_relay_next"] {
                        let result = read("target", poll).await;
                        let blocks = result["result"]["content"].as_array().unwrap();
                        assert_hint(&blocks[1], REQUIRED, &cancelled);
                        assert!(
                            blocks[1..]
                                .iter()
                                .filter_map(|b| b["text"].as_str())
                                .all(|t| !t.contains("outcome complete"))
                        );
                    }
                    call(
                        "target",
                        "gent_ack",
                        json!({"message_id":marker["message_id"]}),
                    )
                    .await;
                    let result = read("target", "gent_inbox").await;
                    let blocks = result["result"]["content"].as_array().unwrap();
                    let inbox: Vec<gent_protocol::Message> =
                        serde_json::from_str(blocks[0]["text"].as_str().unwrap()).unwrap();
                    assert_eq!(inbox.len(), 2);
                    assert_eq!(inbox[1].id, turn);
                    let hint = blocks[1]["text"].as_str().unwrap();
                    assert_hint(&blocks[1], REQUIRED, &action);
                    assert!(hint.contains("If cancellation is in doubt, check gent_relay_next."));
                    assert!(
                        hint.contains(&format!("turn_id {turn} and outcome cancelled instead."))
                    );
                    let head = read("target", "gent_relay_next").await;
                    assert_hint(&head["result"]["content"][1], REQUIRED, &cancelled);
                    call("target", "gent_relay_respond", json!({"turn_id":turn,"request_id":request_id(),"outcome":"cancelled","text":answer,"files":files})).await
                }
            };
            let (status, response) = tokio::join!(sending, answering);
            let message_id = response["message_id"].as_str().unwrap();
            assert_eq!(status["state"], "completed");
            assert_eq!(status["final_message_id"], message_id);
            assert_eq!(status["responses"][0]["text"], answer);
            let result = read("caller", "gent_inbox").await;
            let blocks = result["result"]["content"].as_array().unwrap();
            let inbox: Vec<Value> =
                serde_json::from_str(blocks[0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(inbox.len(), 1);
            assert_eq!(inbox[0]["id"], message_id);
            assert_eq!(inbox[0]["text"], answer);
            assert_eq!(inbox[0]["files"], files);
            assert_eq!(
                inbox[0]["relay"]["kind"],
                if isolated { "complete" } else { "cancelled" }
            );
            assert_eq!(
                blocks[1]["text"],
                format!(
                    "Gent message {message_id}: Present this relay response verbatim to the user with its attachments."
                )
            );
            assert_eq!(blocks[2]["data"], files[0]["data_base64"]);
            call("caller", "gent_ack", json!({"message_id":message_id})).await;
        }
        assert_eq!(
            read("target", "gent_relay_next").await["result"]["content"],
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
