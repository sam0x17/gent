use gent_daemon::config;
use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn availability_reports_and_edits_only_this_node_without_a_daemon() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("node");
    let original = config::initialize(&home, "local").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_gent"))
            .arg("--home")
            .arg(&home)
            .args(["node", "availability"])
            .args(args)
            .output()
            .unwrap()
    };
    let status = |args: &[&str]| -> Value {
        let output = run(args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let before = fs::read(config::path(&home)).unwrap();
    let initial = status(&["--json"]);
    assert_eq!(initial["availability"], "auto");
    assert!(matches!(
        initial["effective"].as_str(),
        Some("auto" | "occasional")
    ));
    assert_eq!(run(&["sometimes"]).status.code(), Some(2));
    assert_eq!(run(&["always", "other-node"]).status.code(), Some(2));
    assert_eq!(fs::read(config::path(&home)).unwrap(), before);

    for value in ["always", "occasional", "auto"] {
        let output = status(&[value, "--json"]);
        assert_eq!(status(&["--json"]), output);
        assert_eq!(output["availability"], value);
        if value == "auto" {
            assert_eq!(output, initial);
        } else {
            assert_eq!(output["effective"], value);
        }
    }
    let output = run(&[]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Availability") && text.contains("Effective"));
    assert!(text.contains("future web connector placement"));
    let saved = config::load(&home).unwrap();
    assert_eq!(saved.node.id, original.node.id);
    assert_eq!(saved.applied_revision, original.applied_revision);
}
