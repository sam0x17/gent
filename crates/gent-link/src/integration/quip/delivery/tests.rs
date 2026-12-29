use super::*;
use crate::integration::install;
use gent_daemon::config;
use gent_protocol::{FilePart, OwnerOp, Policy};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::os::unix::{fs::PermissionsExt, net::UnixListener};
use uuid::Uuid;

mod scheduled;

#[tokio::test]
async fn daemon_probe_requires_the_profiles_live_private_socket() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = Profile {
        state: root.path().to_owned(),
        config: root.path().to_owned(),
    };
    let socket = profile.state.join("daemon.sock");
    let other = profile.state.join("other.sock");
    let _other_daemon = UnixListener::bind(&other)?;
    std::os::unix::fs::symlink(other, &socket)?;
    assert!(check_socket(&profile).await.is_err());
    fs::remove_file(&socket)?;
    let daemon = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o666))?;
    assert!(check_socket(&profile).await.is_err());
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    check_socket(&profile).await?;
    drop(daemon);
    // Concurrently spawning processes can briefly hold a copy of the
    // listening fd between fork and exec. The stale socket file stays put.
    timeout(Duration::from_secs(2), async {
        while check_socket(&profile).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn receipt_requires_success_and_exact_echo_with_bounded_private_diagnostics() {
    let session = Uuid::new_v4().to_string();
    let message = Uuid::new_v4().to_string();
    let run = |output: String, exit: u8| {
        let mut cmd = Command::new("/bin/sh");
        cmd.env_clear().args([
            "-c",
            "printf '%s' \"$1\"; exit \"$2\"",
            "fixture",
            &output,
            &exit.to_string(),
        ]);
        receipt(cmd, &session, &message, Duration::from_secs(2))
    };
    let packet = |s: &str, m: &str, d: &str| {
        json!({"ok":true,"session_id":s,"message_id":m,"disposition":d}).to_string()
    };
    for disposition in ["started_turn", "queued", "held"] {
        run(packet(&session, &message, disposition), 0)
            .await
            .unwrap();
    }
    for (output, status) in [
        (packet(&session, &message, "held"), 1),
        (packet(&message, &session, "held"), 0),
        (packet(&session, &session, "queued"), 0),
        (packet(&session, &message, "PRIVATE-CLI-OUTPUT"), 0),
        (
            json!({"ok":false,"session_id":session,"message_id":message,"disposition":"queued"})
                .to_string(),
            0,
        ),
        ("{}".into(), 0),
        ("PRIVATE-CLI-OUTPUT".into(), 0),
        ("x".repeat(RECEIPT_LIMIT as usize + 1), 0),
        (
            format!("{} {{}}", packet(&session, &message, "started_turn")),
            0,
        ),
    ] {
        let error = run(output, status).await.unwrap_err();
        assert!(!format!("{error:#}").contains("PRIVATE-CLI-OUTPUT"));
    }
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("30");
    assert!(
        receipt(cmd, &session, &message, Duration::from_millis(50))
            .await
            .unwrap_err()
            .to_string()
            .contains("timed out")
    );
}

// The test executable is re-entered to exercise normal absolute binary resolution
// and installation under a minimal service PATH without mutating other tests' env.
const WORKER: &str = "GENT_QUIP_DELIVERY_TEST_ROOT";
const CLI: &str = r#"#!/bin/sh
set -eu
if [ "$5" = mcp ] && [ "$6" = list ]; then
    printf '[{"name":"gent","enabled":false}]\n'
    exit 0
fi
[ "$1" = --state-dir ] && [ "$3" = --config-dir ] && [ "$5" = deliver ]
[ "$6" = --session ] && [ "$8" = --from ] && [ "${10}" = --message-id ]
[ -z "${HOME+x}${GENT_QUIP_DELIVERY_TEST_ROOT+x}${QUIP_HOME+x}${SYNTHETIC_CREDENTIAL+x}" ]
[ "$PWD" = / ]
state="$2"
if [ "$#" = 11 ]; then
    printf '%s\n' "$9" >> "$state/checkin-labels"
    /bin/cat > /dev/null
    printf '{"ok":true,"disposition":"queued","session_id":"%s","message_id":"%s"}\n' "$7" "${11}"
    exit 0
fi
[ "${12}" = --expects-reply ] && [ "$#" = 12 ]
printf '%s\n' "$@" >> "$state/calls"
if [ ! -e "$state/accepted" ]; then
    /bin/cat > "$state/accepted"
    # Accepted, but the connection to the caller died before a receipt arrived.
    exit 1
fi
/usr/bin/cmp "$state/accepted" -
printf '{"ok":true,"disposition":"held","session_id":"%s","message_id":"%s"}\n' "$7" "${11}"
"#;

#[tokio::test]
async fn lost_receipt_recovers_through_the_daemon_with_the_original_mail() -> Result<()> {
    if let Some(path) = std::env::var_os(WORKER) {
        return worker(Path::new(&path)).await;
    }
    isolated(
        "integration::quip::delivery::tests::lost_receipt_recovers_through_the_daemon_with_the_original_mail",
        CLI,
    )
    .await
}

async fn isolated(test: &str, script: &str) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let bin = root.join(".local/bin");
    fs::create_dir_all(&bin)?;
    fs::write(bin.join("quip"), script)?;
    fs::set_permissions(bin.join("quip"), fs::Permissions::from_mode(0o700))?;
    let status = Command::new(std::env::current_exe()?)
        .args(["--exact", test, "--nocapture"])
        .env_clear()
        .env("HOME", &root)
        .env("PATH", "")
        .env("QUIP_HOME", root.join("wrong-state"))
        .env("SYNTHETIC_CREDENTIAL", "fixture")
        .env(WORKER, &root)
        .kill_on_drop(true)
        .status()
        .await?;
    ensure!(status.success(), "Quip delivery fixture failed");
    ensure!(
        root.join("gent/state.sqlite3").is_file(),
        "Quip delivery fixture did not run"
    );
    Ok(())
}

fn install_fixture(root: &Path, home: &Path) -> Result<(Profile, String)> {
    assert_eq!(
        executable::resolve(Host::Quip)?,
        root.join(".local/bin/quip")
    );
    let profile = Profile {
        state: root.join("Quip state"),
        config: root.join("Quip config"),
    };
    config::private_dir(&profile.state)?;
    install::change(
        home,
        install::Args {
            host: Host::Quip,
            config_dir: Some(profile.config.clone()),
            wake: false,
            wake_socket: None,
            vscode: false,
            vscode_window_host: None,
            no_vscode: false,
            vscode_settings: None,
        },
        true,
    )?;
    let settings_path = profile.config.join("settings.toml");
    let disabled = fs::read_to_string(&settings_path)?;
    let approved = disabled.replace("enabled = false", "enabled = true");
    fs::write(&settings_path, &approved)?;
    assert!(enabled(home, &profile)?);
    Ok((profile, disabled))
}

async fn worker(root: &Path) -> Result<()> {
    let home = root.join("gent");
    let session = Uuid::new_v4().to_string();
    let cfg = config::initialize(&home, "quip-test")?;
    let (profile, disabled) = install_fixture(root, &home)?;
    let settings_path = profile.config.join("settings.toml");
    let approved = fs::read_to_string(&settings_path)?;
    let node = home.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let daemon = tokio::spawn(async move {
        gent_daemon::run_until(&node, async {
            let _ = stopped.await;
        })
        .await
    });
    let sender = config::secret();
    let key = config::secret();
    for (key, name) in [(&sender, "sender"), (&key, "recipient")] {
        rpc(
            &home,
            key,
            AgentOp::Register {
                name: name.into(),
                provider: "quip".into(),
            },
        )
        .await?;
    }
    let recipient = rpc(&home, &key, AgentOp::Identity).await?["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let files = rpc(&home, &sender, AgentOp::FilePaths).await?;
    let inbox_path = Path::new(files["import_directory"].as_str().unwrap()).join("scoped.txt");
    config::write_private(&inbox_path, b"PRIVATE-FILE-BYTES")?;
    let imported = rpc(
        &home,
        &sender,
        AgentOp::FileImport {
            request_id: Uuid::now_v7().to_string(),
            name: "scoped.txt".into(),
            media_type: "text/plain".into(),
        },
    )
    .await?;
    let sent = rpc(
        &home,
        &sender,
        AgentOp::RequestReply {
            recipient,
            request_id: Uuid::now_v7().to_string(),
            text: "  Quoted mail\n@private-file\n".into(),
            files: vec![FilePart {
                name: "inline.txt".into(),
                media_type: "text/plain".into(),
                data_base64: "c2VjcmV0".into(),
            }],
            file_ids: vec![imported["file"]["id"].as_str().unwrap().to_owned()],
        },
    )
    .await?;
    let message = sent["message_id"].as_str().unwrap();
    let sweep = || dispatch(&home, &profile, &session, &key);
    assert!(sweep().await.is_err());
    assert_eq!(
        rpc(&home, &key, AgentOp::WakePending).await?["pending"][0]["message_id"],
        message
    );
    let socket = profile.state.join("daemon.sock");
    let _listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    assert!(sweep().await.is_err());
    let show = || {
        crate::owner(
            &home,
            OwnerOp::WakeShow {
                message_id: message.into(),
            },
        )
    };
    let uncertain = show().await?;
    assert_eq!(uncertain["state"], "uncertain");
    assert_eq!(
        uncertain["target"],
        json!({"host":"quip","session_id":session})
    );
    let prompt = fs::read_to_string(profile.state.join("accepted"))?;
    assert_eq!(
        uncertain["direct"]["input_hash"],
        format!("{:x}", Sha256::digest(prompt.as_bytes()))
    );
    assert!(
        prompt.contains("  Quoted mail\n@private-file\n")
            && prompt.contains("scoped.txt")
            && prompt.contains("inline.txt")
    );
    assert!(!prompt.contains("PRIVATE-FILE-BYTES") && !prompt.contains("c2VjcmV0"));
    assert!(!prompt.contains(inbox_path.to_str().unwrap()));

    let read = rpc(
        &home,
        &key,
        AgentOp::WakeDirectRead {
            message_id: message.into(),
            attempt_id: uncertain["attempt_id"].as_str().unwrap().into(),
            target: WakeTarget::Quip {
                session_id: session.clone(),
            },
        },
    )
    .await?;
    let delivery: WakeDelivery = serde_json::from_value(read["delivery"].clone())?;
    let mut named = delivery.clone();
    for suffix in [
        '"', '<', '>', '&', '\\', '`', '\n', '\u{85}', '\u{200d}', '\u{202e}', ' ',
    ] {
        named.sender.name = format!("team{suffix}");
        assert_eq!(origin_label(&named, &named.prompt()), named.message.sender);
    }
    for name in [String::new(), "é".repeat(65), " sender".into()] {
        named.sender.name = name;
        assert_eq!(origin_label(&named, &named.prompt()), named.message.sender);
    }
    named.sender.name = "é".repeat(64);
    assert_eq!(origin_label(&named, &named.prompt()), named.sender.name);
    assert_eq!(
        origin_label(&named, &named.quip_inbox_prompt()),
        named.message.sender
    );
    let binary = executable::resolve(Host::Quip)?;
    let mut expired = delivery.clone();
    expired.message.expires_at = 0;
    assert!(!deliver(&home, &profile, &binary, &session, &expired, &prompt, false).await?);

    stop.send(()).unwrap();
    daemon.await??;
    let node = home.clone();
    let daemon = tokio::spawn(async move { gent_daemon::run(&node).await });
    let calls = profile.state.join("calls");
    let first = fs::read_to_string(&calls)?;
    let args: Vec<_> = first.lines().collect();
    assert_eq!(
        args,
        [
            "--state-dir",
            profile.state.to_str().unwrap(),
            "--config-dir",
            profile.config.to_str().unwrap(),
            "deliver",
            "--session",
            &session,
            "--from",
            "sender",
            "--message-id",
            message,
            "--expects-reply"
        ]
    );
    fs::write(&settings_path, disabled)?;
    // The installation can be disabled after an eligible direct read.
    assert!(
        !deliver(
            &home, &profile, &binary, &session, &delivery, &prompt, false
        )
        .await?
    );
    sweep().await?;
    fs::write(&settings_path, approved)?;
    crate::owner(
        &home,
        OwnerOp::SetPolicy {
            policy: Policy::default(),
        },
    )
    .await?;
    sweep().await?;
    crate::owner(&home, OwnerOp::SetPolicy { policy: cfg.policy }).await?;
    let rename = |name: &str, generation| {
        rpc(
            &home,
            &sender,
            AgentOp::Rename {
                name: name.into(),
                expected_generation: generation,
            },
        )
    };
    let generation = rpc(&home, &sender, AgentOp::Identity).await?["registration_generation"]
        .as_u64()
        .unwrap();
    rename("renamed", generation).await?;
    sweep().await?;
    assert_eq!(show().await?, uncertain);
    assert_eq!(fs::read_to_string(&calls)?, first);
    let generation = rpc(&home, &sender, AgentOp::Identity).await?["registration_generation"]
        .as_u64()
        .unwrap();
    rename("sender", generation).await?;
    sweep().await?;
    let submitted = show().await?;
    assert_eq!(submitted["attempt_id"], uncertain["attempt_id"]);
    assert_eq!(submitted["state"], "submitted");
    assert_eq!(submitted["submission_id"], message);
    assert!(submitted["inbox_seen_at"].is_null());
    sweep().await?;
    assert_eq!(fs::read_to_string(calls)?, first.repeat(2));
    // File check-ins omit the sender name from the claimed bytes. Render the
    // same synthetic check-in through the CLI before and after a rename.
    let mut checkin = delivery;
    checkin.message.relay = None;
    checkin.message.id = Uuid::new_v4().to_string();
    let checkin_prompt = checkin.prompt_for(PromptFormat::FileCheckin);
    for name in ["old label", "new label"] {
        checkin.sender.name = name.into();
        assert_eq!(
            checkin.prompt_for(PromptFormat::FileCheckin),
            checkin_prompt
        );
        assert!(
            deliver(
                &home,
                &profile,
                &binary,
                &session,
                &checkin,
                &checkin_prompt,
                false
            )
            .await?
        );
    }
    assert_eq!(
        fs::read_to_string(profile.state.join("checkin-labels"))?,
        format!("{}\n", checkin.message.sender).repeat(2)
    );
    daemon.abort();
    Ok(())
}
