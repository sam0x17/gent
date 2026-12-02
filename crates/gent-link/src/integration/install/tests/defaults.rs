use super::*;
use clap::Parser;

fn options(host: Host, directory: &Path, flags: &[&str]) -> Args {
    let mut words = vec![
        "gent",
        "integration",
        "install",
        host.name(),
        "--config-dir",
        directory.to_str().unwrap(),
    ];
    words.extend_from_slice(flags);
    let cli = crate::Cli::try_parse_from(words).unwrap();
    let Some(crate::Command::Integration {
        command: crate::integration::Command::Install(args),
    }) = cli.command
    else {
        panic!("install arguments")
    };
    args
}

#[test]
fn window_host_survives_reinstall_and_only_explicit_route_changes_retire_the_launcher() {
    let (_temp, layout, spec) = fixture(Host::Codex);
    config::initialize(&spec.home, "window-host").unwrap();
    let settings = layout.directory.join("settings.json");
    let flags = ["--vscode", "--vscode-settings", settings.to_str().unwrap()];
    let host = layout.directory.join("selected-codex");
    std::os::unix::fs::symlink("/bin/sh", &host).unwrap();
    let mut window = flags.to_vec();
    window.extend(["--vscode-window-host", host.to_str().unwrap()]);
    let install = |flags: &[&str]| {
        change(
            &spec.home,
            options(Host::Codex, &layout.directory, flags),
            true,
        )
    };
    let shared = install(&flags).unwrap();
    let selected = install(&window).unwrap();
    let ide = &selected["vscode"];
    assert_eq!(ide["transport"], "window_server");
    assert_eq!(ide["window_host"], json!(host));
    assert_ne!(ide["installation_id"], shared["vscode"]["installation_id"]);
    assert_eq!(install(&[]).unwrap()["vscode"], *ide);
    assert_eq!(install(&window).unwrap()["vscode"], *ide);
    let record = get(&layout.record());
    let mut invalid = flags.to_vec();
    let launcher = layout.ide_launcher();
    invalid.extend(["--vscode-window-host", launcher.to_str().unwrap()]);
    assert!(install(&invalid).is_err());
    assert_eq!(record, get(&layout.record()));
    let restored = install(&flags).unwrap();
    assert_eq!(restored["vscode"]["transport"], "shared_server");
    assert_ne!(
        restored["vscode"]["installation_id"],
        ide["installation_id"]
    );
    assert_eq!(restored["wake_socket"], shared["wake_socket"]);
}

#[test]
fn default_installs_always_enable_wake() {
    for host in [Host::Codex, Host::ClaudeCode] {
        let (_temp, layout, spec) = fixture(host);
        config::initialize(&spec.home, "defaults").unwrap();
        let initial = change(&spec.home, options(host, &layout.directory, &[]), true).unwrap();
        assert_eq!(initial["delivery"]["mode"], "wake");
        assert_eq!(initial["delivery"]["state"], "configured_unverified");
        assert_eq!(initial["delivery"]["conversation_verified"], false);
        let record = get(&layout.record());
        let server = get(&layout.server);
        let again = change(&spec.home, options(host, &layout.directory, &[]), true).unwrap();
        assert_eq!(initial, again);
        assert_eq!(get(&layout.record()), record);
        assert_eq!(get(&layout.server), server);
    }
}

#[test]
fn default_reinstall_keeps_custom_socket_and_vscode_until_explicitly_removed() {
    let (_temp, layout, spec) = fixture(Host::Codex);
    config::initialize(&spec.home, "defaults").unwrap();
    let settings = layout.directory.join("settings.json");
    let custom = layout.directory.join("custom.sock");
    let initial = change(
        &spec.home,
        options(
            Host::Codex,
            &layout.directory,
            &[
                "--wake-socket",
                custom.to_str().unwrap(),
                "--vscode",
                "--vscode-settings",
                settings.to_str().unwrap(),
            ],
        ),
        true,
    )
    .unwrap();
    let record = get(&layout.record());
    let repeated = change(
        &spec.home,
        options(Host::Codex, &layout.directory, &[]),
        true,
    )
    .unwrap();
    assert_eq!(repeated, initial);
    assert_eq!(get(&layout.record()), record);
    // Simulate losing the install's final journal write. A plain retry retains
    // the pending custom socket and IDE route, not the former absent setup.
    let (snapshot, mut state) = layout.read().unwrap();
    state.pending = Some(Transition {
        after: state.installed.take(),
    });
    save(&snapshot, &state).unwrap();
    let recovered = change(
        &spec.home,
        options(Host::Codex, &layout.directory, &[]),
        true,
    )
    .unwrap();
    assert_eq!(recovered, initial);
    let removed = change(
        &spec.home,
        options(Host::Codex, &layout.directory, &["--no-vscode"]),
        true,
    )
    .unwrap();
    assert!(removed["vscode"].is_null());
    assert_eq!(removed["wake_socket"], json!(custom));
    assert!(!layout.ide_launcher().exists());
    assert!(
        document::VscodeDocument::parse(Some(&get(&settings)))
            .unwrap()
            .entry
            .is_none()
    );
}

#[test]
fn contradictory_delivery_flags_are_rejected_before_installation() {
    for flags in [
        vec!["--no-wake"],
        vec!["--no-wake", "--vscode"],
        vec!["--vscode", "--no-vscode"],
        vec!["--no-wake", "--wake-socket", "/tmp/unused.sock"],
    ] {
        let mut args = vec!["gent", "integration", "install", "codex"];
        args.extend(flags);
        assert!(crate::Cli::try_parse_from(args).is_err());
    }
}
