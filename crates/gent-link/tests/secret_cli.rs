use std::{fs, os::unix::fs::symlink, process::Command};

#[test]
fn human_cli_discloses_only_public_key_material_and_status() {
    let temp = tempfile::tempdir().unwrap();
    let alias = temp.path().join("tmp");
    symlink(temp.path(), &alias).unwrap();
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_gent"))
            .current_dir(temp.path())
            .env_remove("GENT_HOME")
            .env_remove("HOME")
            .args(["secret"])
            .args(args)
            .output()
            .unwrap()
    };
    let keygen = call(&["keygen", "--identity", "tmp/key"]);
    assert!(keygen.status.success());
    let stdout = std::str::from_utf8(&keygen.stdout).unwrap();
    let url = stdout
        .split_whitespace()
        .find(|w| w.starts_with("https://gent.link/"))
        .unwrap();
    let recipient = url
        .strip_prefix("https://gent.link/assets/secret-handoff.html#")
        .unwrap();
    assert!(recipient.starts_with("age1") && stdout.split_whitespace().any(|w| w == recipient));
    let identity = fs::read_to_string(alias.join("key")).unwrap();
    let marker = "synthetic-value-only-for-the-cli-test";
    fs::write(alias.join("input"), marker).unwrap();
    let sealed = call(&[
        "seal",
        "--recipient",
        recipient,
        "--input",
        "tmp/input",
        "--out",
        "tmp/armor",
    ]);
    assert!(sealed.status.success());
    let args = [
        "open",
        "--identity",
        "tmp/key",
        "--input",
        "tmp/armor",
        "--out",
        "tmp/output",
    ];
    let opened = call(&args);
    assert!(opened.status.success());
    let denied = call(&args);
    assert!(!denied.status.success() && denied.stdout.is_empty());
    for result in [keygen, sealed, opened, denied] {
        for stream in [result.stdout, result.stderr] {
            let text = String::from_utf8(stream).unwrap();
            assert!(!text.contains(marker));
            assert!(!text.contains(identity.trim()) && !text.contains("AGE-SECRET-KEY-"));
            assert!(!text.contains("BEGIN AGE ENCRYPTED FILE"));
        }
    }
    assert!(fs::read(alias.join("output")).unwrap() == marker.as_bytes());
}
