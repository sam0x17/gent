use super::*;

#[tokio::test]
async fn named_connectors_never_advertise_oauth_or_challenge_a_missing_url() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("web");
    config::initialize(&home, "web").unwrap();
    registry::capability::create(&home).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("http://{address}");
    let server = Running::start(&home, listener, origin.clone(), address.to_string(), None).await;
    let client = client();
    for path in [
        "/mcp",
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-authorization-server",
        "/oauth/authorize",
        "/oauth/token",
    ] {
        let response = client.get(format!("{origin}{path}")).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert!(!response.headers().contains_key("www-authenticate"));
    }
    let url = registry::capability::url(&home, &origin, false).unwrap();
    let response = rpc(
        &client,
        &url,
        "initialize",
        json!({
            "protocolVersion":"2026-07-28", "capabilities":{},
            "clientInfo":{"name":"connector-probe","version":"1"}
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key("www-authenticate"));
    server.close().await;
}

async fn rpc(
    client: &reqwest::Client,
    url: &str,
    method: &str,
    params: Value,
) -> reqwest::Response {
    let mut request = client
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", method);
    if let Some(name) = params["name"].as_str() {
        request = request.header("mcp-name", name);
    }
    request
        .json(&json!({"jsonrpc":"2.0", "id":1, "method":method,
            "params":params}))
        .send()
        .await
        .unwrap()
}

async fn tool_result(client: &reqwest::Client, url: &str, name: &str, arguments: Value) -> Value {
    let response = rpc(
        client,
        url,
        "tools/call",
        json!({"name":name,"arguments":arguments,
        "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{}}}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut value: Value = response.json().await.unwrap();
    assert!(value.get("error").is_none(), "{name}: {value}");
    value["result"].take()
}

async fn call(client: &reqwest::Client, url: &str, name: &str, arguments: Value) -> Value {
    let result = tool_result(client, url, name, arguments).await;
    assert_ne!(result["isError"], true, "{name}: {result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

async fn hosted_connector(f: &Fixture) -> (Running, String) {
    registry::capability::create(&f.home).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap().to_string();
    let origin = format!("http://{host}");
    let url = registry::capability::url(&f.home, &origin, false).unwrap();
    let mut registry = Registry::open(&f.home).unwrap();
    registry.access = crate::gateway::access::AccessRoute::Hosted;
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
    (server, url)
}

#[tokio::test]
async fn hosted_conversation_reads_both_final_reply_attachments_after_ack_and_retry() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let f = Fixture::new();
    let daemon = Daemon::start(&f.home).await;
    let (server, url) = hosted_connector(&f).await;
    let client = client();
    let hosted = |name, args| call(&client, &url, name, args);
    let register = async |name: &str| {
        let opened = hosted("gent_conversation_open", json!({})).await;
        assert_eq!(opened["access_route"]["mode"], "hosted_bridge");
        let handle = opened["conversation"].clone();
        let chat = hosted(
            "gent_register",
            json!({"conversation":handle,"name":name,"provider":"web"}),
        )
        .await;
        assert_eq!(chat["access_route"]["mode"], "hosted_bridge");
        (handle, chat["agent"]["id"].clone())
    };
    let (recipient, recipient_id) = register("recipient").await;
    let (outsider, outsider_id) = register("outsider").await;
    assert_ne!(recipient_id, outsider_id);
    let recipient_call = |tool, mut args: Value| {
        args["conversation"] = recipient.clone();
        hosted(tool, args)
    };
    let source = |name, args| server.call(&client, &f.token, "a", name, args);
    let sender = source(
        "gent_register",
        json!({"name":"source","provider":"fixture"}),
    )
    .await;
    let pattern = |start: u8, size| (start..=255).cycle().take(size).collect::<Vec<_>>();
    let files = [
        ("first.bin", pattern(0, 31_823)),
        ("second.bin", pattern(1, 60_683)),
    ];
    let mut import_ids = Vec::new();
    for (name, bytes) in &files {
        let file = import_file_for_chat_a(&f, bytes, name, "application/octet-stream").await;
        import_ids.push(file["id"].clone());
    }

    let sending = recipient_call(
        "gent_send",
        json!({
            "recipient":sender["agent"]["id"],"request_id":request_id(),"text":"Send both files"
        }),
    );
    let answering = async {
        let turn = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let inbox = source("gent_inbox", json!({})).await;
                if let Some(id) = inbox[0]["id"].as_str() {
                    break id.to_owned();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let args = json!({"message_id":turn,"request_id":request_id(),
            "text":"Both files","file_ids":import_ids});
        let sent = source("gent_reply", args.clone()).await;
        (args, sent)
    };
    let (completed, (mut reply, sent)) = tokio::join!(sending, answering);
    assert_eq!(completed["state"], "completed");
    assert_eq!(completed["final_message_id"], sent["message_id"]);
    let inbox = recipient_call("gent_inbox", json!({})).await;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["id"], sent["message_id"]);
    assert_eq!(inbox[0]["relay"]["kind"], "complete");
    assert_eq!(inbox[0]["files"], json!([]));
    assert_eq!(
        inbox[0]["attachments"],
        completed["responses"][0]["attachments"]
    );

    let check_files = async |message: &Value| {
        let attachments = message["attachments"].as_array().unwrap();
        assert_eq!(attachments.len(), files.len());
        // The sender still lacks a file receipt after the message is acknowledged.
        let status = source("gent_message_status", json!({"message_id":message["id"]})).await;
        assert_eq!(status["recipient_acknowledged"], message["acknowledged"]);
        let outgoing = status["attachments"].as_array().unwrap();
        assert_eq!(outgoing.len(), attachments.len());
        for (sent, file) in outgoing.iter().zip(attachments) {
            assert_eq!(sent["id"], file["id"]);
            assert_eq!(sent["local_verified"], true);
            assert_eq!(sent["recipient_verification"], "unknown");
        }
        for (file, (name, bytes)) in attachments.iter().zip(&files) {
            assert!(!import_ids.contains(&file["id"]));
            assert_eq!(file["name"], *name);
            assert_eq!(file["byte_length"], bytes.len());
            let status = recipient_call("gent_file_status", json!({"file_id":file["id"]})).await;
            assert_eq!(status["state"], "ready");
            assert_eq!(status["local_verified"], true);
            assert_eq!(status["file"], *file);
            let chunk = recipient_call(
                "gent_file_read",
                json!({"file_id":file["id"],"chunk_index":0}),
            )
            .await;
            assert_eq!(chunk["file"], *file);
            assert_eq!(chunk.get("next_chunk_index"), Some(&Value::Null));
            let decoded = STANDARD
                .decode(chunk["data_base64"].as_str().unwrap())
                .unwrap();
            assert!(decoded == *bytes, "incorrect bytes for {name}");
        }
    };
    check_files(&inbox[0]).await;

    // The same connector must isolate handles, and import IDs belong to the source alone.
    let attachments = inbox[0]["attachments"].as_array().unwrap();
    for (file, import_id) in attachments.iter().zip(&import_ids) {
        for (chat, id) in [(&outsider, &file["id"]), (&recipient, import_id)] {
            let status = json!({"conversation":chat,"file_id":id});
            let read = json!({"conversation":chat,"file_id":id,"chunk_index":0});
            for (tool, args) in [("gent_file_status", status), ("gent_file_read", read)] {
                let denied = tool_result(&client, &url, tool, args).await;
                assert_eq!(denied["isError"], true, "{tool} allowed an unauthorized ID");
                assert_eq!(
                    denied["content"],
                    json!([{"type":"text","text":"file unavailable"}])
                );
            }
        }
    }
    recipient_call("gent_ack", json!({"message_id":sent["message_id"]})).await;
    let retry = source("gent_reply", reply.clone()).await;
    assert_eq!(retry["duplicate"], true);
    assert_eq!(retry["message_id"], sent["message_id"]);

    // A new request ID would create a second final answer, even with identical files.
    reply["request_id"] = json!(request_id());
    let second = server
        .rpc(
            &client,
            &f.token,
            "tools/call",
            json!({
                "name":"gent_reply","arguments":reply,"_meta":{"test/conversation":"a"}
            }),
        )
        .await;
    assert!(second.get("error").is_none(), "{second}");
    assert_eq!(second["result"]["isError"], true);
    let error = second["result"]["content"][0]["text"].as_str().unwrap();
    assert!(error.starts_with("relay turn already finished"), "{error}");
    assert!(error.contains("file_ids"), "{error}");
    assert_eq!(recipient_call("gent_inbox", json!({})).await, json!([]));
    let recovered = recipient_call(
        "gent_wait",
        json!({"message_id":completed["message_id"],"wait_seconds":0}),
    )
    .await;
    assert_eq!(recovered["state"], "completed");
    assert_eq!(recovered["responses"].as_array().unwrap().len(), 1);
    let message = &recovered["responses"][0];
    assert_eq!(message["id"], sent["message_id"]);
    assert_eq!(message["acknowledged"], true);
    assert_eq!(message["attachments"], inbox[0]["attachments"]);
    check_files(message).await;
    server.close().await;
    daemon.close(&f.home).await;
}

#[tokio::test]
async fn named_connector_can_follow_pending_send_and_wait_actions() {
    let f = Fixture::new();
    registry::capability::create(&f.home).unwrap();
    let daemon = Daemon::start(&f.home).await;
    let server = f.start().await;
    let base = server.url.trim_end_matches("/mcp");
    let url = registry::capability::url(&f.home, base, false).unwrap();
    let client = client();
    let caller =
        call(&client, &url, "gent_conversation_open", json!({})).await["conversation"].clone();
    call(
        &client,
        &url,
        "gent_register",
        json!({"conversation":caller,"name":"caller","provider":"web"}),
    )
    .await;
    let target_call = |name, args| server.call(&client, &f.token, "target", name, args);
    let target = target_call(
        "gent_register",
        json!({"name":"target","provider":"native"}),
    )
    .await;
    let args = json!({"conversation":caller,"recipient":target["agent"]["id"],"request_id":request_id(),"text":"Question"});

    // Rotate after admission so the initial send's status read loses its permit.
    let rotate = async {
        loop {
            let inbox = target_call("gent_inbox", json!({})).await;
            if let Some(id) = inbox[0]["id"].as_str() {
                return (
                    registry::capability::url(&f.home, base, true).unwrap(),
                    id.to_owned(),
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (fallback, rotation) = tokio::join!(
        call(&client, &url, "gent_send", args.clone()),
        tokio::time::timeout(Duration::from_secs(5), rotate),
    );
    let (rotated, turn) = rotation.unwrap();
    assert_eq!(fallback["state"], "pending");
    assert_eq!(fallback["message_id"], turn);
    assert!(
        fallback["next_action"]["arguments"]
            .get("after_message_id")
            .is_none()
    );
    assert!(
        fallback["instruction"]
            .as_str()
            .unwrap()
            .contains("lookup unavailable")
    );
    let progress = target_call(
        "gent_relay_respond",
        json!({"turn_id":turn,"request_id":request_id(),"text":"Working","outcome":"progress"}),
    )
    .await;
    // An identical send now takes the ordinary pending path with a response cursor.
    let sent = call(&client, &rotated, "gent_send", args).await;
    assert_eq!(sent["duplicate"], true);
    assert_eq!(sent["state"], "pending");
    assert_eq!(sent["next_after"], progress["message_id"]);
    let wait = |result: &Value| {
        assert_eq!(result["next_action"]["tool"], "gent_wait");
        call(
            &client,
            &rotated,
            "gent_wait",
            result["next_action"]["arguments"].clone(),
        )
    };
    let pending = wait(&fallback).await;
    assert_eq!(pending["state"], "pending");
    assert_eq!(pending["responses"][0]["id"], progress["message_id"]);
    target_call(
        "gent_reply",
        json!({"message_id":turn,"request_id":request_id(),"text":"Done"}),
    )
    .await;
    for result in [&sent, &pending] {
        let arguments = &result["next_action"]["arguments"];
        assert!(arguments["conversation"] == caller);
        assert_eq!(arguments["after_message_id"], progress["message_id"]);
        let completed = wait(result).await;
        assert_eq!(completed["turn_id"], turn);
        assert_eq!(completed["state"], "completed");
        assert_eq!(completed["responses"].as_array().unwrap().len(), 1);
        assert_eq!(completed["responses"][0]["text"], "Done");
    }
    server.close().await;
    daemon.close(&f.home).await;
}

#[tokio::test]
async fn url_authentication_rotation_and_revocation_keep_chat_identities() {
    let f = Fixture::new();
    registry::capability::create(&f.home).unwrap();
    registry::capability::create(&f.home).unwrap();
    let daemon = Daemon::start(&f.home).await;
    let server = f.start().await;
    let base = server.url.trim_end_matches("/mcp").to_owned();
    let url = registry::capability::url(&f.home, &base, false).unwrap();
    let client = client();
    let init = rpc(
        &client,
        &url,
        "initialize",
        json!({"protocolVersion":"2026-07-28",
        "capabilities":{},"clientInfo":{"name":"phone","version":"1"}}),
    )
    .await;
    assert_eq!(init.status(), StatusCode::OK);
    let init = init.text().await.unwrap();
    assert!(!init.contains("gent_g1."));
    let chat =
        call(&client, &url, "gent_conversation_open", json!({})).await["conversation"].clone();
    let other =
        call(&client, &url, "gent_conversation_open", json!({})).await["conversation"].clone();
    let agent = call(
        &client,
        &url,
        "gent_register",
        json!({"conversation":chat,"name":"phone","provider":"synthetic"}),
    )
    .await;
    let second = call(
        &client,
        &url,
        "gent_register",
        json!({"conversation":other,"name":"other","provider":"synthetic"}),
    )
    .await;
    assert_ne!(agent["agent"]["id"], second["agent"]["id"]);
    assert!(
        !Registry::open(&f.home)
            .unwrap()
            .listing()
            .unwrap()
            .to_string()
            .contains("gent_g1.")
    );
    let rotated = registry::capability::url(&f.home, &base, true).unwrap();
    assert_ne!(url, rotated);
    let invalid = rpc(&client, &url, "tools/list", json!({})).await;
    assert_eq!(invalid.status(), StatusCode::NOT_FOUND);
    assert!(!invalid.headers().contains_key("www-authenticate"));
    let identity = call(
        &client,
        &rotated,
        "gent_identity",
        json!({"conversation":chat}),
    )
    .await;
    assert_eq!(identity["agent"]["id"], agent["agent"]["id"]);
    for invalid in [
        format!("{base}/mcp/{}", f.token),
        format!("{rotated}?secret=x"),
        format!("{rotated}/more"),
    ] {
        assert!(
            !rpc(&client, &invalid, "tools/list", json!({}))
                .await
                .status()
                .is_success()
        );
    }
    // Copying a valid URL's secret to another node cannot authenticate it there.
    let different = Fixture::new();
    let second_server = different.start().await;
    let wrong = format!(
        "{}/{}",
        second_server.url,
        rotated.rsplit('/').next().unwrap()
    );
    assert_eq!(
        rpc(&client, &wrong, "tools/list", json!({})).await.status(),
        StatusCode::NOT_FOUND
    );
    second_server.close().await;
    server.close().await;
    let server = f.start().await;
    let url =
        registry::capability::url(&f.home, server.url.trim_end_matches("/mcp"), false).unwrap();
    assert_eq!(
        call(&client, &url, "gent_identity", json!({"conversation":chat})).await["agent"]["id"],
        agent["agent"]["id"]
    );
    registry::capability::revoke(&f.home).unwrap();
    assert_eq!(
        rpc(&client, &url, "tools/list", json!({})).await.status(),
        StatusCode::NOT_FOUND
    );
    assert!(registry::capability::url(&f.home, &base, true).is_err());
    server.close().await;
    daemon.close(&f.home).await;
}
