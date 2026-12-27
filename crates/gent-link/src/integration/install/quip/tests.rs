use super::super::tests::{fixture, get, put};
use super::*;
use std::os::unix::fs::PermissionsExt;

const BASE: &str = "# user profile\nschema_version = 1\nrevision = 42 # keep\n\n[execution]\nmode = 'journal_only'\n";
const OTHER: &str = "\n# user's server\n[mcp.servers.notes]\ntransport = 'stdio'\nexecutable = '/bin/echo'\ncwd = '/'\n";

fn approve(layout: &Layout) {
    let text = get(&layout.server);
    let enabled = text.replace("enabled = false", "enabled = true");
    assert_ne!(enabled, text);
    put(&layout.server, &enabled);
}

#[test]
fn approval_follows_only_the_exact_owned_command_and_completed_record() {
    let (_dir, layout, spec) = fixture(Host::Quip);
    let original = format!("{BASE}{OTHER}");
    put(&layout.server, &original);
    fs::write(&spec.binary, "").unwrap();
    fs::set_permissions(&spec.binary, fs::Permissions::from_mode(0o700)).unwrap();
    let active = || quip_installed(&spec.home, &layout.directory).unwrap();
    assert!(!active());
    mutate(&layout, &spec.home, Some(spec.clone())).unwrap();
    let status = super::super::inspect(&layout, &spec.home).unwrap();
    assert_eq!(status["state"], "approval_required");
    assert!(status["next"].as_str().unwrap().contains("mcp enable gent"));
    assert!(!active());
    let entry = Settings::read(&layout.server).unwrap().entry.unwrap();
    assert_eq!(entry["executable"], json!(spec.binary));
    assert_eq!(entry["cwd"], json!(spec.home));
    assert_eq!(
        entry["args"],
        json!(["--home", spec.home, "mcp", "serve", "--host", "quip"])
    );
    assert_eq!(entry["connection_scope"], "chat");
    assert_eq!(
        entry["inherit_environment"],
        json!([
            "HOME",
            "QUIP_SESSION_ID",
            "QUIP_HOME",
            "QUIP_CONFIG_HOME",
            "QUIP_MCP_SCOPE"
        ])
    );
    assert!(!get(&layout.record()).contains("notes"));

    approve(&layout);
    assert!(active());
    assert!(!quip_installed(&layout.directory, &layout.directory).unwrap());
    let approved = get(&layout.server);
    mutate(&layout, &spec.home, Some(spec.clone())).unwrap();
    assert_eq!(get(&layout.server), approved);
    for (from, to) in [
        ("serve", "other"),
        (
            "connection_scope = \"chat\"",
            "connection_scope = \"daemon\"",
        ),
        ("QUIP_SESSION_ID", "OTHER"),
    ] {
        let edited = approved.replace(from, to);
        assert_ne!(edited, approved);
        put(&layout.server, &edited);
        assert!(!active());
        assert!(mutate(&layout, &spec.home, None).is_err());
        assert_eq!(get(&layout.server), edited);
    }
    put(&layout.server, &approved);
    let mut repinned = spec.clone();
    repinned.binary = std::env::current_exe().unwrap();
    mutate(&layout, &spec.home, Some(repinned.clone())).unwrap();
    assert!(!active());
    approve(&layout);
    assert!(active());
    let (record, mut state) = layout.read().unwrap();
    state.pending = Some(Transition { after: None });
    save(&record, &state).unwrap();
    assert!(!active());
    mutate(&layout, &spec.home, None).unwrap();
    assert_eq!(get(&layout.server), original);
    assert!(!active());
}

#[test]
fn fresh_install_and_uninstall_restore_absence_or_keep_subsequent_user_changes() {
    let (_dir, layout, spec) = fixture(Host::Quip);
    mutate(&layout, &spec.home, Some(spec.clone())).unwrap();
    assert_eq!(fs::metadata(&layout.server).unwrap().mode() & 0o777, 0o600);
    mutate(&layout, &spec.home, None).unwrap();
    assert!(!layout.server.exists());
    // Even a byte-for-byte copy of Gent's starter file can be user-owned.
    put(&layout.server, INITIAL);
    mutate(&layout, &spec.home, Some(spec.clone())).unwrap();
    mutate(&layout, &spec.home, None).unwrap();
    assert_eq!(get(&layout.server), INITIAL);
    fs::remove_file(&layout.server).unwrap();
    mutate(&layout, &spec.home, Some(spec.clone())).unwrap();
    put(&layout.server, &(get(&layout.server) + OTHER));
    mutate(&layout, &spec.home, None).unwrap();
    assert!(get(&layout.server).contains(OTHER.trim_start()));
    assert!(Settings::read(&layout.server).unwrap().entry.is_none());
}

#[test]
fn inline_tables_foreign_entries_and_unsupported_or_shared_profiles() {
    let (_dir, layout, spec) = fixture(Host::Quip);
    let inline = format!(
        "mcp = {{ servers = {{ notes = {{ transport = 'stdio', executable = '/bin/echo', cwd = '/' }} }} }} # keep\n{BASE}"
    );
    put(&layout.server, &inline);
    mutate(&layout, &spec.home, Some(spec.clone())).unwrap();
    mutate(&layout, &spec.home, None).unwrap();
    assert_eq!(get(&layout.server), inline);
    for original in [
        format!("{BASE}\n[mcp.servers.gent]\ntransport = 'stdio'\n"),
        BASE.replace("schema_version = 1", "schema_version = 2"),
        format!("mcp = 'invalid'\n{BASE}"),
    ] {
        put(&layout.server, &original);
        assert!(mutate(&layout, &spec.home, Some(spec.clone())).is_err());
        assert_eq!(get(&layout.server), original);
    }
    put(&layout.server, BASE);
    fs::set_permissions(&layout.server, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(mutate(&layout, &spec.home, Some(spec.clone())).is_err());
    assert_eq!(get(&layout.server), BASE);
}

#[test]
fn bound_default_profile_wins_over_configuration_only_directories() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let quip = home.join(".quip");
    let legacy = home.join(".strapon");
    assert_eq!(default_directory(home).unwrap(), quip);
    files::directory(&legacy).unwrap();
    put(&legacy.join("settings.toml"), BASE);
    assert_eq!(default_directory(home).unwrap(), legacy);
    files::directory(&quip).unwrap();
    put(&quip.join("settings.toml"), BASE);
    assert_eq!(default_directory(home).unwrap(), quip);
    for (state, expected) in [("strapon", &legacy), ("quip", &quip)] {
        let path = home.join(".local/share").join(state);
        files::directory(&path).unwrap();
        put(&path.join("binding.json"), "{}");
        assert_eq!(&default_directory(home).unwrap(), expected);
    }
}

#[test]
fn scope_probe_uses_an_isolated_profile_and_expires() {
    let (_root, layout, spec) = fixture(Host::Quip);
    let binary = layout.directory.join("quip");
    let write = |shell: &str| {
        put(&binary, &format!("#!/bin/sh\n{shell}\n"));
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    };
    write(
        r#"test "$1" = --state-dir && test "$3" = --config-dir && test "$5" = mcp && test "$6" = list && test -f "$4/settings.toml" && test ! -e "$2""#,
    );
    probe(&binary, &spec, Duration::from_secs(5)).unwrap();
    write("exit 1");
    assert!(probe(&binary, &spec, Duration::from_secs(5)).is_err());
    write("exec sleep 15");
    let start = Instant::now();
    assert!(
        probe(&binary, &spec, Duration::from_millis(60))
            .unwrap_err()
            .to_string()
            .contains("timed out")
    );
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(!layout.server.exists() && !layout.record().exists());
}

#[test]
fn guided_enable_checks_the_profile_and_uses_quips_saved_result() {
    let (_root, layout, mut spec) = fixture(Host::Quip);
    spec.binary = std::env::current_exe().unwrap();
    let cli = layout.directory.join("quip");
    let script = |body: &str| {
        put(&cli, &format!("#!/bin/sh\nset -eu\n{body}\n"));
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    };
    put(&layout.server, &format!("{BASE}{OTHER}"));
    mutate(&layout, &spec.home, Some(spec.clone())).unwrap();
    let before = get(&layout.server);
    let attempt = || enable(&layout, &spec, &cli, Duration::from_secs(3));
    for body in ["exit 9", "exit 0"] {
        script(body);
        let error = attempt().unwrap_err().to_string();
        assert!(error.contains(&enable_command(&layout)));
        assert_eq!(get(&layout.server), before);
    }
    script("exec sleep 15");
    let err = enable(&layout, &spec, &cli, Duration::from_millis(60)).unwrap_err();
    assert!(format!("{err:#}").contains("timed out"));
    script(
        r#"test "$#" = 5 && test "$1" = --config-dir && test "$2" = "$(dirname "$0")"
test "$3" = mcp && test "$4" = enable && test "$5" = gent
test ! -e "$2/attempt"
touch "$2/attempt"
sed 's/enabled = false/enabled = true/' "$2/settings.toml" > "$2/changed"
cat "$2/changed" > "$2/settings.toml""#,
    );
    let edited = before.replace("serve\"", "other\"");
    assert_ne!(before, edited);
    put(&layout.server, &edited);
    assert!(attempt().is_err());
    assert!(!layout.directory.join("attempt").exists());
    put(&layout.server, &before);
    attempt().unwrap();
    assert!(quip_installed(&spec.home, &layout.directory).unwrap());
    fs::remove_file(&cli).unwrap();
    attempt().unwrap();
    assert_eq!(
        get(&layout.server),
        before.replace("enabled = false", "enabled = true")
    );
}
