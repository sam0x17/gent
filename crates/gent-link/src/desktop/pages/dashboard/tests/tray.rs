use super::*;
use gent_protocol::{AgentOp, Request as Rpc};
use std::time::Duration;

#[tokio::test]
async fn both_windows_observe_publications_and_tray_actions_through_the_owner_socket() -> Result<()>
{
    let (_root, home) = paid_home();
    let lock = gent_daemon::DaemonLock::acquire(&home)?;
    let stop = tokio_util::sync::CancellationToken::new();
    let daemon = tokio::spawn(gent_daemon::run_locked_until(
        lock,
        stop.clone().cancelled_owned(),
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        while !home.join("daemon.sock").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let key = config::secret();
    let agent = |action| {
        crate::request(
            &home,
            Rpc::Agent {
                credential: key.clone(),
                action,
            },
        )
    };
    let entry = agent(AgentOp::Register {
        name: "Tray fixture".into(),
        provider: "generic-mcp".into(),
    })
    .await?;
    let id = &entry["agent"]["id"];
    let publish = |revision, html: &str| AgentOp::DashboardPublish {
        expected_revision: revision,
        title: "Report".into(),
        file_id: None,
        html: Some(html.into()),
        actions: Some(vec![gent_protocol::dashboard::Action {
            id: "inspect".into(),
            label: "Inspect".into(),
            message: "Inspect fixture".into(),
        }]),
    };
    let main = r#"{"op":"dashboard"}"#;
    let tray = r#"{"op":"tray_dashboard"}"#;
    let open =
        |request_id: &str| json!({"op":"tray_dashboard_open","request_id":request_id}).to_string();
    let mut pages = Pages::default();
    let ticket = Uuid::new_v4().to_string();
    let empty = pages.respond(&home, &open(&ticket)).await;
    assert_eq!(
        empty,
        json!({"page":"tray_dashboard","request_id":ticket,"rows":[],"hidden":[],"grid_columns":2,"grid_rows":0})
    );
    assert!(pages.respond(&home, main).await["example"]["board"]["static_html"].is_string());

    agent(publish(0, "<p>First</p>")).await?;
    let first = pages.respond(&home, main).await;
    let popout = json!({"op":"popout_dashboard","agent":id,"request_id":ticket}).to_string();
    let detached = pages.respond(&home, &popout).await;
    assert_eq!(detached["page"], "popout_dashboard");
    assert_eq!(detached["request_id"], ticket);
    assert_eq!(detached["rows"][0]["board"], first["rows"][0]["board"]);
    assert!(detached.get("hidden").is_none());
    for _ in 0..2 {
        let ticket = Uuid::new_v4().to_string().to_uppercase();
        let opened = pages.respond(&home, &open(&ticket)).await;
        assert_eq!(opened["page"], "tray_dashboard");
        assert_eq!(opened["request_id"], ticket);
        assert_eq!(opened["rows"][0]["board"]["html"], "<p>First</p>");
        assert_eq!(opened["rows"], first["rows"]);
        assert_eq!(opened["hidden"], first["hidden"]);
        assert_eq!(
            pages.respond(&home, tray).await,
            json!({"page":"tray_dashboard","unchanged":true})
        );
    }
    assert_eq!(
        pages.respond(&home, main).await,
        json!({"page":"dashboard","unchanged":true})
    );

    for (op, other, collapsed) in [
        ("dashboard_collapse", tray, true),
        ("tray_dashboard_collapse", main, false),
    ] {
        let edit = json!({"op":op,"agent":id,"collapsed":collapsed}).to_string();
        let changed = pages.respond(&home, &edit).await;
        assert_eq!(changed["visibility_changed"], true);
        let observed = pages.respond(&home, other).await;
        assert_eq!(observed["rows"], changed["rows"]);
        assert_eq!(observed["rows"][0]["collapsed"], collapsed);
        assert_eq!(observed["rows"][0]["revision"], 1);
        assert_eq!(observed["rows"][0]["board"]["html"], "<p>First</p>");
        assert_eq!(pages.respond(&home, other).await["unchanged"], true);
    }

    agent(publish(1, "<p>Second</p>")).await?;
    for op in [tray, main] {
        let reply = pages.respond(&home, op).await;
        assert_eq!(reply["rows"][0]["revision"], 2);
        assert_eq!(reply["rows"][0]["board"]["html"], "<p>Second</p>");
    }

    let click = |revision, widget| {
        json!({"op":"tray_dashboard_click","agent":id,"revision":revision,"widget":widget})
            .to_string()
    };
    for rejected in [click(1, "inspect"), click(2, "undeclared")] {
        assert!(pages.respond(&home, &rejected).await["error"].is_string());
    }
    let sent = pages.respond(&home, &click(2, "inspect")).await;
    assert_eq!(sent["page"], "tray_dashboard");
    assert_eq!(sent["notice"], "Action sent to chat.");
    let inbox = agent(AgentOp::Inbox).await?;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert!(
        inbox[0]["text"]
            .as_str()
            .unwrap()
            .contains("Inspect fixture")
    );
    let refresh = json!({"op":"tray_dashboard_refresh","agent":id,"revision":2}).to_string();
    let pending = pages.respond(&home, &refresh).await;
    assert_eq!(pending["refresh_agent"], *id);
    assert_eq!(pending["refresh_revision"], 2);
    assert_eq!(pending["refresh_pending"], true);
    assert_eq!(
        pages.respond(&home, main).await["rows"][0]["refresh_pending"],
        true
    );

    let restore = json!({"op":"dashboard_restore","agent":id}).to_string();
    for (hide_op, other_read, other_click) in [
        ("tray_dashboard_hide", main, "dashboard_click"),
        ("dashboard_hide", tray, "tray_dashboard_click"),
    ] {
        let hide = json!({"op":hide_op,"agent":id}).to_string();
        let hidden = pages.respond(&home, &hide).await;
        assert_eq!(pages.respond(&home, &popout).await["rows"], json!([]));
        assert_eq!(hidden["visibility_changed"], true);
        assert_eq!(hidden["rows"], json!([]));
        assert_eq!(hidden["hidden"][0]["agent"], *id);
        let stale_click =
            json!({"op":other_click,"agent":id,"revision":2,"widget":"inspect"}).to_string();
        assert_eq!(
            pages.respond(&home, &stale_click).await["error"],
            "Dashboard changed. Refresh before clicking."
        );
        let observed = pages.respond(&home, other_read).await;
        assert!(observed.get("visibility_changed").is_none());
        assert_eq!(observed["hidden"], hidden["hidden"]);
        assert_eq!(observed["rows"], json!([]));
        for reply in [&hidden, &observed] {
            match reply["page"].as_str() {
                Some("tray_dashboard") => assert!(reply.get("example").is_none()),
                Some("dashboard") => {
                    assert_eq!(reply["all_hidden"], true);
                    assert!(reply["example"].is_object());
                }
                page => panic!("unexpected page {page:?}"),
            }
        }
        let restored = pages.respond(&home, &restore).await;
        assert_eq!(restored["visibility_changed"], true);
        assert_eq!(
            pages.respond(&home, tray).await["rows"][0]["board"]["html"],
            "<p>Second</p>"
        );
    }

    stop.cancel();
    daemon.await??;
    let ticket = Uuid::new_v4().to_string();
    let offline = pages.respond(&home, &open(&ticket)).await;
    assert_eq!(offline["request_id"], ticket);
    assert_eq!(offline["page"], "tray_dashboard");
    assert_eq!(offline["read_failed"], true);
    assert_eq!(offline["rows"], json!([]));
    assert_eq!(offline["hidden"], json!([]));
    fs::remove_file(home.join("test-entitlement"))?;
    let detached = pages.respond(&home, &popout).await;
    assert_eq!(detached["rows"], json!([]));
    assert_eq!(detached["pro_required"], true);
    let free = pages.respond(&home, &open(&ticket)).await;
    assert_eq!(free["request_id"], ticket);
    assert_eq!(free["rows"], json!([]));
    assert_eq!(free["pro_required"], true);
    assert!(free.get("example").is_none());
    assert!(pages.respond(&home, tray).await.get("example").is_none());
    assert!(pages.respond(&home, main).await["example"]["board"]["static_html"].is_string());
    Ok(())
}

#[tokio::test]
async fn tray_hide_validates_the_publisher_and_hides_only_the_selected_card() {
    let (_root, home) = paid_home();
    let file = active_file(&home).unwrap();
    let selected = Uuid::new_v4();
    let sibling = Uuid::new_v4();
    let rows = vec![board(selected, "Runner"), board(sibling, "Runner")];
    let mut pages = Pages::default();
    for page in [&mut pages.dashboard, &mut pages.tray_dashboard] {
        page.refresh(&file, Layout::default(), rows.clone())
            .unwrap();
    }

    for agent in ["invalid".to_owned(), Uuid::new_v4().to_string()] {
        let hide = |op| json!({"op":op,"agent":agent}).to_string();
        let main = pages.respond(&home, &hide("dashboard_hide")).await;
        let tray = pages.respond(&home, &hide("tray_dashboard_hide")).await;
        assert!(main["error"].is_string());
        assert_eq!(tray["error"], main["error"]);
        assert!(main.get("visibility_changed").is_none());
        assert!(tray.get("visibility_changed").is_none());
        assert!(!file.exists());
    }

    let hidden = pages
        .respond(&home, &request("tray_dashboard_hide", selected))
        .await;
    assert_eq!(hidden["page"], "tray_dashboard");
    assert_eq!(hidden["hidden"][0]["agent"], json!(selected));
    assert_eq!(hidden["rows"].as_array().unwrap().len(), 1);
    assert_eq!(hidden["rows"][0]["agent"], json!(sibling));
    assert!(pages.dashboard.view.is_none());
}
