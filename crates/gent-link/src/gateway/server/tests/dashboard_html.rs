use super::*;

#[tokio::test]
async fn dashboard_attach_html_uses_bound_chat_file_and_revision() {
    let f = Fixture::new();
    gent_daemon::entitlements::grant_test(&f.home, &config::load(&f.home).unwrap());
    let daemon = Daemon::start(&f.home).await;
    let server = f.start().await;
    let client = client();
    let call = |chat, name, args| server.call(&client, &f.token, chat, name, args);
    let rejected = |chat: &str, revision: u64, file: &str| {
        server.rpc(&client, &f.token, "tools/call", json!({"name":"gent_dashboard_attach_html",
            "arguments":{"expected_revision":revision,"file_id":file},"_meta":{"test/conversation":chat}}))
    };
    let board = json!({"title":"Native","widgets":[{"id":"status","kind":"text","label":"Run","value":"Ready"}]});
    let mut publisher = None;
    for chat in ["a", "b"] {
        let registration = call(
            chat,
            "gent_register",
            json!({"name":chat, "provider":"fixture"}),
        )
        .await;
        if chat == "a" {
            publisher = registration["agent"]["id"].as_str().map(str::to_owned);
        }
        call(
            chat,
            "gent_dashboard_define",
            json!({"expected_revision":0,"board":board}),
        )
        .await;
    }
    let html = "<main>Résumé</main>";
    let file = import_file_for_chat_a(&f, html.as_bytes(), "card.html", "text/html").await;
    let id = file["id"].as_str().unwrap();
    let denied = rejected("b", 1, id).await;
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(
        denied["result"]["content"],
        rejected("b", 1, &uuid::Uuid::new_v4().to_string()).await["result"]["content"]
    );
    assert_eq!(rejected("a", 0, id).await["result"]["isError"], true);
    for (bytes, mime) in [
        (&b"plain"[..], "text/plain"),
        (&[0xff], "text/html"),
        (&[], "text/html"),
        (&vec![b'x'; 65_537], "text/html"),
    ] {
        let invalid = import_file_for_chat_a(&f, bytes, "invalid.html", mime).await;
        assert_eq!(
            rejected("a", 1, invalid["id"].as_str().unwrap()).await["result"]["isError"],
            true
        );
    }
    let attach = json!({"expected_revision":1,"file_id":id});
    for _ in 0..2 {
        assert_eq!(
            call("a", "gent_dashboard_attach_html", attach.clone()).await,
            json!({"revision":2})
        );
    }
    let read = call("a", "gent_dashboard_get", json!({})).await;
    assert_eq!(read, json!({"revision":2,"board":board}));
    let list = owner(&f.home, OwnerOp::Dashboards { after: None }).await;
    for row in list["rows"].as_array().unwrap() {
        let expected = if row["chat"] == "a" { Some(html) } else { None };
        assert_eq!(row["board"]["static_html"].as_str(), expected);
        assert_eq!(row["board"]["widgets"], board["widgets"]);
    }
    let mut forged = board.clone();
    forged["static_html"] = json!(html);
    let invalid = server
        .rpc(
            &client,
            &f.token,
            "tools/call",
            json!({"name":"gent_dashboard_define",
        "arguments":{"expected_revision":1,"board":forged}, "_meta":{"test/conversation":"b"}}),
        )
        .await;
    assert_eq!(invalid["result"]["isError"], true);
    owner(
        &f.home,
        OwnerOp::Revoke {
            agent_id: publisher.unwrap(),
        },
    )
    .await;
    let list = owner(&f.home, OwnerOp::Dashboards { after: None }).await;
    assert_eq!(list["rows"].as_array().unwrap().len(), 1);
    assert_eq!(list["rows"][0]["chat"], "b");
    assert_eq!(list["rows"][0]["board"], board);
    assert_eq!(rejected("a", 2, id).await["result"]["isError"], true);
    server.close().await;
    daemon.close(&f.home).await;
}

#[tokio::test]
async fn dashboard_publish_authenticates_import_and_returns_committed_receipt() {
    let f = Fixture::new();
    gent_daemon::entitlements::grant_test(&f.home, &config::load(&f.home).unwrap());
    let daemon = Daemon::start(&f.home).await;
    let server = f.start().await;
    let client = client();
    let call = |chat, name, args| server.call(&client, &f.token, chat, name, args);
    let mut agent = Value::Null;
    for chat in ["a", "b"] {
        let entry = call(
            chat,
            "gent_register",
            json!({"name":chat,"provider":"fixture"}),
        )
        .await;
        if chat == "a" {
            agent = entry["agent"]["id"].clone();
        }
    }
    let html = "<main>Résumé</main>".repeat(2000);
    let file = import_file_for_chat_a(&f, html.as_bytes(), "published.html", "text/html").await;
    let args = json!({"title":"Progress","expected_revision":0,"file_id":file["id"]});
    let rejected = |chat: &str, args: Value| {
        server.rpc(
            &client,
            &f.token,
            "tools/call",
            json!({
        "name":"gent_dashboard_publish","arguments":args,"_meta":{"test/conversation":chat}}),
        )
    };
    assert_eq!(rejected("b", args.clone()).await["result"]["isError"], true);
    let mut both = args.clone();
    both["html"] = "duplicate".into();
    assert_eq!(rejected("a", both).await["result"]["isError"], true);
    let receipt = call("a", "gent_dashboard_publish", args.clone()).await;
    assert_eq!(receipt["agent"], agent);
    assert_eq!(receipt["revision"], 1);
    use sha2::{Digest, Sha256};
    assert_eq!(
        receipt["sha256"],
        format!("{:x}", Sha256::digest(html.as_bytes()))
    );
    assert_eq!(call("a", "gent_dashboard_publish", args).await, receipt);
    assert_eq!(
        call("a", "gent_dashboard_get", json!({})).await["board"]["html"],
        html
    );
    let gallery = owner(&f.home, OwnerOp::Dashboards { after: None }).await;
    assert_eq!(gallery["rows"][0]["board"]["html"], html);
    assert_eq!(
        rejected(
            "a",
            json!({"title":"Changed","expected_revision":0,"html":"new"})
        )
        .await["result"]["isError"],
        true
    );
    std::fs::remove_file(f.home.join("test-entitlement")).unwrap();
    assert_eq!(
        rejected(
            "a",
            json!({"title":"No lease","expected_revision":1,"html":"x"})
        )
        .await["result"]["isError"],
        true
    );
    server.close().await;
    daemon.close(&f.home).await;
}

#[tokio::test]
async fn published_actions_bind_to_the_chat_and_compare_before_retry() {
    let f = Fixture::new();
    gent_daemon::entitlements::grant_test(&f.home, &config::load(&f.home).unwrap());
    let daemon = Daemon::start(&f.home).await;
    let server = f.start().await;
    let client = client();
    let call = |chat, name, args| server.call(&client, &f.token, chat, name, args);
    let register = || json!({"name":"Builds","provider":"fixture"});
    let publisher = call("a", "gent_register", register()).await["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    call("b", "gent_register", register()).await;
    let args = |revision| json!({"title":"Builds","expected_revision":revision,"html":"<main>Ready</main>"});
    let inspect = json!({"id":"inspect","label":"Inspect build","message":"Report failures."});
    let trace = json!({"id":"trace","label":"Trace","message":"Describe the timeline."});
    let with = |revision, actions: Value| {
        let mut doc = args(revision);
        doc["actions"] = actions;
        doc
    };
    let publish = |args| call("a", "gent_dashboard_publish", args);
    let first = publish(with(0, json!([inspect, trace]))).await;
    assert_eq!(first["revision"], 1);
    assert_eq!(first["agent"], publisher);
    let get = || call("a", "gent_dashboard_get", json!({}));
    assert_eq!(get().await["board"]["actions"], json!([inspect, trace]));
    assert_eq!(publish(args(1)).await, first);
    let sent = owner(
        &f.home,
        OwnerOp::DashboardClick {
            agent: publisher,
            revision: 1,
            widget: "inspect".into(),
            request_id: uuid::Uuid::now_v7().to_string(),
        },
    )
    .await;
    let inbox = call("a", "gent_inbox", json!({})).await;
    assert_eq!(inbox[0]["id"], sent["message_id"]);
    assert_eq!(
        inbox[0]["text"],
        "Dashboard action Inspect build (inspect) selected in Gent Desktop:\nReport failures."
    );
    assert_eq!(call("b", "gent_inbox", json!({})).await, json!([]));

    let rejected = |args| {
        server.rpc(
            &client,
            &f.token,
            "tools/call",
            json!({
        "name":"gent_dashboard_publish","arguments":args,"_meta":{"test/conversation":"a"}}),
        )
    };
    for invalid in [
        Value::Null,
        json!([inspect, inspect]),
        json!([{"id":"bad key","label":"Inspect","message":"Report."}]),
        json!([{"id":"inspect","label":" ","message":"Report."}]),
        json!([{"id":"inspect","label":"Inspect","message":"  "}]),
        json!([{"id":"inspect","label":"Inspect","message":"é".repeat(1025)}]),
        json!([{"id":"inspect","label":"Inspect","message":"Report.","recipient":"other"}]),
        json!(
            (0..32)
                .map(|i| json!({"id":i.to_string(),"label":"Go","message":"Report."}))
                .collect::<Vec<_>>()
        ),
    ] {
        assert_eq!(rejected(with(1, invalid)).await["result"]["isError"], true);
    }
    assert_eq!(get().await["revision"], 1);
    let mut revised = inspect.clone();
    revised["message"] = "Report the latest failures.".into();
    let changed = with(1, json!([revised, trace]));
    let second = publish(changed.clone()).await;
    assert_eq!(second["revision"], 2);
    assert_eq!(second["sha256"], first["sha256"]);
    assert_eq!(publish(changed).await, second);
    assert_eq!(
        rejected(with(1, json!([inspect, trace]))).await["result"]["isError"],
        true
    );
    let ordered = publish(with(2, json!([trace, revised]))).await;
    assert_eq!(ordered["revision"], 3);
    let mut cadence = args(3);
    cadence["html"] = "<main>Finished</main>".into();
    assert_eq!(publish(cadence).await["revision"], 4);
    assert_eq!(get().await["board"]["actions"], json!([trace, revised]));
    assert_eq!(publish(with(4, json!([]))).await["revision"], 5);
    assert_eq!(get().await["board"]["actions"], json!([]));
    server.close().await;
    daemon.close(&f.home).await;
}
