use std::process::Command;

#[test]
fn login_is_discoverable_and_accepts_the_auth_login_options() {
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_gent"))
            .arg("--home")
            .arg(home.path())
            .args(args)
            .output()
            .unwrap()
    };
    let help = |args: &[&str]| {
        let output = run(args);
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(
        help(&["--help"])
            .lines()
            .any(|line| line.split_whitespace().next() == Some("login"))
    );
    let alias = help(&["login", "--help"]);
    let canonical = help(&["auth", "login", "--help"]);
    let options = alias.split_once("Options:").unwrap().1;
    assert_eq!(options, canonical.split_once("Options:").unwrap().1);
    for name in ["--headless", "--no-browser", "--service"] {
        assert!(options.contains(name));
    }

    let completions = help(&["completions", "fish"]);
    assert!(completions.lines().any(|line| {
        line.contains("__fish_gent_needs_command") && line.contains("-a \"login\"")
    }));

    for command in [&["login"][..], &["auth", "login"]] {
        let conflict = run(&[command, &["--headless", "--no-browser"]].concat());
        assert_eq!(conflict.status.code(), Some(2));
        // The shared login handler rejects this origin before any network request.
        let invalid = run(&[command, &["--json", "--service", "invalid"]].concat());
        assert_eq!(invalid.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid service origin"));
        assert!(invalid.stdout.is_empty());
    }
}
