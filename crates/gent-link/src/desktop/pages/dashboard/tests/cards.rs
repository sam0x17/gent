use super::*;

fn order(reply: &Value) -> Vec<Uuid> {
    reply["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| serde_json::from_value(row["agent"].clone()).unwrap())
        .collect()
}

fn move_card(op: &str, agent: Uuid, before: Option<Uuid>) -> String {
    json!({"op":op,"agent":agent,"before":before}).to_string()
}

fn collapse(op: &str, agent: Uuid, collapsed: bool) -> String {
    json!({"op":op,"agent":agent,"collapsed":collapsed}).to_string()
}

fn read(page: &mut Page, file: &Path, rows: &[Row]) -> Value {
    page.refresh(file, Layout::default(), rows.to_vec())
        .unwrap()
}

#[tokio::test]
async fn both_surfaces_merge_edits_and_refresh_cached_cards_even_offline() {
    let (_root, home) = paid_home();
    let file = active_file(&home).unwrap();
    let [a, b, c] = std::array::from_fn(|_| Uuid::new_v4());
    let mut rows = [board(c, "Third"), board(b, "Second"), board(a, "First")];
    rows[0].extra.insert("collapsed".into(), true.into());
    rows[0]
        .board
        .extra
        .insert("html".into(), "<p>private</p>".into());
    let mut pages = Pages::default();
    for page in [&mut pages.tray_dashboard, &mut pages.dashboard] {
        let frame = read(page, &file, &rows);
        assert_eq!(order(&frame), [a, b, c]);
        assert!(
            frame["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["collapsed"] == false)
        );
    }
    assert!(!file.with_extension("layout.json").exists());

    let move_c = move_card("tray_dashboard_move", c, Some(a));
    let moved = pages.respond(&home, &move_c).await;
    assert_eq!(order(&moved), [c, a, b]);
    assert_eq!(moved["visibility_changed"], true);
    assert_eq!(moved["page"], "tray_dashboard");
    // A click from the main window can arrive before its invalidation refresh.
    let collapsed = pages
        .respond(&home, &collapse("dashboard_collapse", a, true))
        .await;
    assert_eq!(collapsed["visibility_changed"], true);
    assert_eq!(order(&collapsed), [c, a, b]);
    assert_eq!(collapsed["rows"][1]["collapsed"], true);
    let tray = pages.respond(&home, r#"{"op":"tray_dashboard"}"#).await;
    assert_eq!(tray["stale"], true);
    assert_eq!(tray["read_failed"], true);
    assert_eq!(order(&tray), [c, a, b]);
    assert_eq!(tray["rows"][1]["collapsed"], true);
    assert!(tray["rows"][0]["board"].get("html").is_none());
    let restored = pages
        .respond(&home, &collapse("tray_dashboard_collapse", a, false))
        .await;
    assert_eq!(restored["stale"], true);
    assert_eq!(restored["rows"][1]["collapsed"], false);
    assert_eq!(restored["visibility_changed"], true);
    assert!(restored["rows"][0]["board"].get("html").is_none());
    let end = move_card("dashboard_move", c, None);
    for _ in 0..2 {
        let frame = pages.respond(&home, &end).await;
        assert_eq!(order(&frame), [a, b, c]);
        assert_eq!(frame["rows"][0]["collapsed"], false);
    }
    let next = read(&mut pages.tray_dashboard, &file, &rows);
    assert_eq!(order(&next), [a, b, c]);
    assert!(next.get("stale").is_none());
    assert_eq!(
        read(&mut pages.tray_dashboard, &file, &rows),
        json!({"unchanged":true})
    );
}

#[tokio::test]
async fn old_hidden_labels_and_absent_publishers_survive_moves_new_boards_and_restart() {
    let (_root, home) = paid_home();
    let file = active_file(&home).unwrap();
    let path = file.with_extension("layout.json");
    let [a, b, c, d, e] = std::array::from_fn(|_| Uuid::new_v4());
    let rows = [board(a, "Alpha"), board(b, "Bravo"), board(c, "Charlie")];
    let legacy = json!({b.to_string():{"chat":"Bravo","title":"Training"}}).to_string();
    config::write_private(&file, legacy.as_bytes()).unwrap();
    let mut pages = Pages::default();
    assert_eq!(order(&read(&mut pages.dashboard, &file, &rows)), [a, c]);
    assert!(!path.exists());
    let moved = pages
        .respond(&home, &move_card("dashboard_move", c, Some(a)))
        .await;
    assert_eq!(order(&moved), [c, a]);
    let collapsed = pages
        .respond(&home, &collapse("dashboard_collapse", c, true))
        .await;
    assert_eq!(collapsed["rows"][0]["collapsed"], true);
    assert_eq!(fs::read_to_string(&file).unwrap(), legacy);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let bytes = fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"order":[c,a,b],"collapsed":[c]})
    );
    for bad in [
        move_card("dashboard_move", a, Some(b)),
        move_card("dashboard_move", b, None),
        move_card("dashboard_move", a, Some(d)),
        collapse("dashboard_collapse", b, true),
        collapse("dashboard_collapse", d, true),
        json!({"op":"dashboard_move","agent":a}).to_string(),
        json!({"op":"dashboard_move","agent":a,"before":"invalid"}).to_string(),
    ] {
        let reply = pages.respond(&home, &bad).await;
        assert!(reply["error"].is_string());
        assert!(reply.get("visibility_changed").is_none());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    let mut restarted = Pages::default();
    let partial = [rows[0].clone(), board(d, "Zulu"), board(e, "Aaron")];
    assert_eq!(
        order(&read(&mut restarted.tray_dashboard, &file, &partial)),
        [a, e, d]
    );
    let moved = restarted
        .respond(&home, &move_card("tray_dashboard_move", d, Some(a)))
        .await;
    assert_eq!(order(&moved), [d, a, e]);
    // Returned boards keep their UUID's position, independently of their label.
    let mut all = partial.to_vec();
    all.extend([board(c, "Renamed"), rows[1].clone()]);
    assert_eq!(
        order(&read(&mut restarted.dashboard, &file, &all)),
        [c, d, a, e]
    );
    let restored = restarted
        .respond(&home, &request("dashboard_restore", b))
        .await;
    assert_eq!(order(&restored), [c, d, a, b, e]);
    assert_eq!(restored["rows"][0]["collapsed"], true);
    assert_eq!(restored["rows"][3]["collapsed"], false);
    assert!(!file.exists());
    assert!(path.exists());
}

#[tokio::test]
async fn switching_profiles_rejects_old_edits_and_recovers_each_profiles_own_state() {
    let (_root, home) = paid_home();
    let original = active_file(&home).unwrap();
    let cfg = crate::node_home::inspect(&home).unwrap();
    let [a, b] = std::array::from_fn(|_| Uuid::new_v4());
    let rows = [board(a, "First"), board(b, "Second")];
    let mut pages = Pages::default();
    read(&mut pages.dashboard, &original, &rows);
    pages
        .respond(&home, &collapse("dashboard_collapse", a, true))
        .await;
    pages
        .respond(&home, &move_card("dashboard_move", b, Some(a)))
        .await;
    let mut other = cfg.clone();
    other.cluster.id = Uuid::new_v4().to_string();
    config::save(&home, &other).unwrap();
    let changed = active_file(&home).unwrap();
    let stale = pages
        .respond(&home, &collapse("dashboard_collapse", a, false))
        .await;
    assert!(stale["error"].is_string());
    assert_eq!(stale["rows"], json!([]));
    assert!(!changed.with_extension("layout.json").exists());
    let frame = read(&mut pages.dashboard, &changed, &rows);
    assert_eq!(order(&frame), [a, b]);
    assert_eq!(frame["rows"][0]["collapsed"], false);
    config::save(&home, &cfg).unwrap();
    let original = read(&mut Pages::default().dashboard, &original, &rows);
    assert_eq!(order(&original), [b, a]);
    assert_eq!(original["rows"][1]["collapsed"], true);
}

#[tokio::test]
async fn failed_edit_preserves_the_last_frame_and_concurrent_preferences() {
    let (_root, home) = paid_home();
    let file = active_file(&home).unwrap();
    let path = file.with_extension("layout.json");
    let [a, b] = std::array::from_fn(|_| Uuid::new_v4());
    let rows = [board(a, "Alpha"), board(b, "Bravo")];
    let mut first = Pages::default();
    let mut second = Pages::default();
    read(&mut first.dashboard, &file, &rows);
    read(&mut second.dashboard, &file, &rows);
    first
        .respond(&home, &move_card("dashboard_move", b, Some(a)))
        .await;
    let missing = request("dashboard_hide", Uuid::new_v4());
    assert!(second.respond(&home, &missing).await["error"].is_string());
    assert_eq!(order(&read(&mut second.dashboard, &file, &rows)), [b, a]);

    first.respond(&home, &request("dashboard_hide", b)).await;
    let saved = crate::managed_file::Snapshot::read(&path).unwrap();
    let edit = collapse("dashboard_collapse", b, true);
    let stale = second.respond(&home, &edit).await;
    assert!(stale["error"].is_string());
    assert!(stale.get("visibility_changed").is_none());
    saved.verify().unwrap();
    let refreshed = read(&mut second.dashboard, &file, &rows);
    assert_eq!(order(&refreshed), [a]);
    saved.verify().unwrap();

    config::write_private(&path, b"invalid").unwrap();
    let rejected = second
        .respond(&home, &collapse("dashboard_collapse", a, true))
        .await;
    assert!(rejected["error"].is_string());
    assert!(rejected.get("visibility_changed").is_none());
    assert_eq!(fs::read(&path).unwrap(), b"invalid");
    assert_eq!(second.dashboard.view_mut().unwrap().render(), refreshed);
}

#[tokio::test]
async fn grid_edits_merge_across_surfaces_and_restart_alongside_legacy_layout() {
    let (_root, home) = paid_home();
    let file = active_file(&home).unwrap();
    let [a, b] = std::array::from_fn(|_| Uuid::new_v4());
    let mut rows = [board(a, "First"), board(b, "Second")];
    rows[0].extra.insert("grid_span".into(), 4.into());
    let layout = file.with_extension("layout.json");
    let legacy = json!({"order":[b,a],"collapsed":[b]}).to_string();
    config::write_private(&layout, legacy.as_bytes()).unwrap();
    let mut pages = Pages::default();
    for page in [&mut pages.dashboard, &mut pages.tray_dashboard] {
        let frame = read(page, &file, &rows);
        assert_eq!(order(&frame), [b, a]);
        assert_eq!(frame["rows"][0]["collapsed"], true);
        assert_eq!(frame["rows"][1]["grid_span"], 1);
        assert_eq!(frame["grid_columns"], 2);
        assert_eq!(frame["grid_rows"], 0);
    }
    let grid = file.with_extension("grid.json");
    assert!(!grid.exists());
    let size = r#"{"op":"dashboard_grid","columns":3,"rows":2}"#;
    let sized = pages.respond(&home, size).await;
    assert_eq!(sized["page"], "dashboard");
    assert_eq!(sized["visibility_changed"], true);
    // A fresh read must detect a size-only change even with identical boards.
    let observed = read(&mut pages.tray_dashboard, &file, &rows);
    assert_eq!(observed["grid_columns"], 3);
    assert_eq!(observed["grid_rows"], 2);
    let span = json!({"op":"tray_dashboard_grid_span","agent":a,"span":4});
    let spanned = pages.respond(&home, &span.to_string()).await;
    assert_eq!(spanned["page"], "tray_dashboard");
    assert_eq!(spanned["visibility_changed"], true);
    assert_eq!(spanned["rows"][1]["grid_span"], 4);
    assert_eq!(spanned["rows"][0]["grid_span"], 1);
    assert_eq!(fs::read_to_string(&layout).unwrap(), legacy);
    assert_eq!(
        fs::metadata(&grid).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let continuous = r#"{"op":"dashboard_grid","columns":2,"rows":0}"#;
    let merged = pages.respond(&home, continuous).await;
    assert_eq!(merged["rows"][1]["grid_span"], 4);
    let offline = pages.respond(&home, r#"{"op":"tray_dashboard"}"#).await;
    assert_eq!(offline["stale"], true);
    assert_eq!(offline["grid_columns"], 2);
    assert_eq!(offline["grid_rows"], 0);
    for dims in [(3, 0), (2, 3), (4, 4), (3, 2)] {
        let request = json!({"op":"tray_dashboard_grid","columns":dims.0,"rows":dims.1});
        let reply = pages.respond(&home, &request.to_string()).await;
        assert_eq!(reply["grid_columns"], dims.0);
        assert_eq!(reply["grid_rows"], dims.1);
    }
    let mut restarted = Pages::default();
    let persisted = read(&mut restarted.dashboard, &file, &rows);
    assert_eq!(order(&persisted), [b, a]);
    assert_eq!(persisted["grid_columns"], 3);
    assert_eq!(persisted["grid_rows"], 2);
    assert_eq!(persisted["rows"][1]["grid_span"], 4);
    assert_eq!(persisted["rows"][0]["collapsed"], true);
    let reset = json!({"op":"dashboard_grid_span","agent":a,"span":1});
    restarted.respond(&home, &reset.to_string()).await;
    restarted.respond(&home, continuous).await;
    assert!(!grid.exists());
    assert_eq!(fs::read_to_string(layout).unwrap(), legacy);
}

#[tokio::test]
async fn grid_validation_and_visibility_reject_edits_without_writing_preferences() {
    let (_root, home) = paid_home();
    let file = active_file(&home).unwrap();
    let [a, b, missing] = std::array::from_fn(|_| Uuid::new_v4());
    let rows = [board(a, "First"), board(b, "Second")];
    let mut pages = Pages::default();
    read(&mut pages.dashboard, &file, &rows);
    let mut other = Pages::default();
    read(&mut other.dashboard, &file, &rows);
    let span = |agent, n| json!({"op":"dashboard_grid_span","agent":agent,"span":n});
    pages.respond(&home, &span(b, 3).to_string()).await;
    pages.respond(&home, &request("dashboard_hide", b)).await;
    let saved = crate::managed_file::Snapshot::read(&file.with_extension("grid.json")).unwrap();
    // Another supervisor still has b in its cached gallery.
    assert!(other.respond(&home, &span(b, 2).to_string()).await["error"].is_string());
    for bad in [
        span(b, 2),
        span(missing, 2),
        span(a, 0),
        span(a, 5),
        json!({"op":"dashboard_grid","columns":3}),
        json!({"op":"dashboard_grid","rows":0}),
        json!({"op":"dashboard_grid","columns":0,"rows":2}),
        json!({"op":"dashboard_grid","columns":5,"rows":2}),
        json!({"op":"dashboard_grid","columns":3,"rows":5}),
        json!({"op":"dashboard_grid","columns":3,"rows":-1}),
        json!({"op":"dashboard_grid","columns":2.5,"rows":0}),
        json!({"op":"popout_dashboard_grid_span","agent":a,"span":2,"request_id":Uuid::new_v4()}),
    ] {
        let rejected = pages.respond(&home, &bad.to_string()).await;
        assert!(rejected["error"].is_string(), "{bad}");
        assert!(rejected.get("visibility_changed").is_none());
        saved.verify().unwrap();
    }
    let restored = pages.respond(&home, &request("dashboard_restore", b)).await;
    assert_eq!(restored["rows"][1]["grid_span"], 3);

    let mut cfg = crate::node_home::inspect(&home).unwrap();
    cfg.cluster.id = Uuid::new_v4().to_string();
    config::save(&home, &cfg).unwrap();
    let stale = pages
        .respond(&home, r#"{"op":"dashboard_grid","columns":4,"rows":3}"#)
        .await;
    assert!(stale["error"].is_string());
    let next_file = active_file(&home).unwrap();
    assert!(!next_file.with_extension("grid.json").exists());
    let switched = read(&mut pages.dashboard, &next_file, &rows);
    assert_eq!(switched["grid_columns"], 2);
    assert_eq!(switched["grid_rows"], 0);
    assert_eq!(switched["rows"][1]["grid_span"], 1);
    saved.verify().unwrap();
}
