use super::*;
use gent_protocol::wake_schedule::{Action, Schedule};

const HOST: &str = r#"#!/bin/sh
set -eu
if [ "$1" = deliver ]; then
    [ "$#" = 2 ] && [ "$2" = --help ]
    [ -z "${HOME+x}${SYNTHETIC_CREDENTIAL+x}" ]
    if read -r body; then exit 1; fi
    echo probe >> "$0.probes"
    if [ -f "$0.pause" ]; then
        while [ -f "$0.pause" ]; do /bin/sleep 0.01; done
    fi
    if [ -f "$0.old" ]; then
        echo 'Usage: quip deliver --session <UUID> [--expects-reply] < BODY'
    else
        echo 'Usage: quip deliver --session <UUID> [--expects-reply] [--scheduled-wake] < BODY'
    fi
    exit 0
fi
if [ "$5" = mcp ] && [ "$6" = list ]; then
    printf '[{"name":"gent","enabled":false}]\n'
    exit 0
fi
[ "$1" = --state-dir ] && [ "$3" = --config-dir ] && [ "$5" = deliver ]
[ "$6" = --session ] && [ "$8" = --from ] && [ "${10}" = --message-id ]
[ "$#" = 11 ] || { [ "$#" = 12 ] && [ "${12}" = --scheduled-wake ]; }
file="$2/${11}"
printf '%s %s %s\n' "$7" "$9" "${12:-plain}" >> "$file.calls"
if [ ! -e "$file" ]; then
    /bin/cat > "$file"
    exit 1
fi
/usr/bin/cmp "$file" -
printf '{"ok":true,"duplicate":true,"disposition":"queued","session_id":"%s","message_id":"%s"}\n' "$7" "${11}"
"#;

async fn enqueue(home: &Path, key: &str, name: &str) -> Result<String> {
    rpc(
        home,
        key,
        AgentOp::Register {
            name: name.into(),
            provider: "quip".into(),
        },
    )
    .await?;
    rpc(
        home,
        key,
        AgentOp::WakeSchedule {
            name: "digest".into(),
            prompt: "Check progress.".into(),
            schedule: Schedule::Interval { seconds: 1 },
            action: Action::WakeChat,
        },
    )
    .await?;
    let id = timeout(Duration::from_secs(12), async {
        loop {
            let jobs = rpc(home, key, AgentOp::WakeSchedules).await?;
            if let Some(id) = jobs["jobs"][0]["last_message_id"].as_str() {
                break Ok::<String, anyhow::Error>(id.to_owned());
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await??;
    rpc(
        home,
        key,
        AgentOp::WakeUnschedule {
            name: "digest".into(),
        },
    )
    .await?;
    Ok(id)
}

#[tokio::test]
async fn optional_hint_preserves_mail_across_cli_changes_and_rechecks_eligibility() -> Result<()> {
    let Some(path) = std::env::var_os(WORKER) else {
        return isolated(
            "integration::quip::delivery::tests::scheduled::optional_hint_preserves_mail_across_cli_changes_and_rechecks_eligibility",
            HOST,
        )
        .await;
    };
    let root = Path::new(&path);
    let home = root.join("gent");
    config::initialize(&home, "scheduled-test")?;
    let (profile, _) = install_fixture(root, &home)?;
    let socket = profile.state.join("daemon.sock");
    let _listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    let node = home.clone();
    let daemon = tokio::spawn(async move { gent_daemon::run(&node).await });
    let old = root.join(".local/bin/quip.old");
    for (name, first, second) in [
        ("roll-back", "--scheduled-wake", "plain"),
        ("upgrade", "plain", "--scheduled-wake"),
    ] {
        let key = config::secret();
        let id = enqueue(&home, &key, name).await?;
        let session = Uuid::new_v4().to_string();
        let sweep = || dispatch(&home, &profile, &session, &key);
        let calls = profile.state.join(format!("{id}.calls"));
        // A missing receipt must never cause an immediate unflagged resend.
        assert!(sweep().await.is_err());
        let first = format!("{session} Gent Scheduler {first}\n");
        assert_eq!(fs::read_to_string(&calls)?, first);
        let body = fs::read_to_string(profile.state.join(&id))?;
        assert!(body.contains("Scheduled wake for your job digest.\n\nCheck progress."));
        assert!(body.contains("does not require a reply"));
        if old.exists() {
            fs::remove_file(&old)?;
        } else {
            fs::write(&old, "")?;
        }
        sweep().await?;
        sweep().await?;
        assert_eq!(
            fs::read_to_string(&calls)?,
            format!("{first}{session} Gent Scheduler {second}\n")
        );
        let saved = crate::owner(
            &home,
            OwnerOp::WakeShow {
                message_id: id.clone(),
            },
        )
        .await?;
        assert_eq!(saved["submission_id"], id);
        assert_eq!(saved["state"], "submitted");
        assert!(saved["inbox_seen_at"].is_null());
    }

    // During a slow CLI probe the user may have already read the message.
    let key = config::secret();
    let id = enqueue(&home, &key, "read-during-probe").await?;
    let session = Uuid::new_v4().to_string();
    let pause = root.join(".local/bin/quip.pause");
    let probes = root.join(".local/bin/quip.probes");
    assert_eq!(fs::read_to_string(&probes)?.lines().count(), 4);
    fs::remove_file(&probes)?;
    fs::write(&pause, "")?;
    let observe = async {
        timeout(Duration::from_secs(3), async {
            while !probes.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        let inbox = rpc(&home, &key, AgentOp::Inbox).await?;
        assert_eq!(inbox[0]["id"], id);
        fs::remove_file(&pause)?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(dispatch(&home, &profile, &session, &key), observe)?;
    assert!(!profile.state.join(format!("{id}.calls")).exists());
    daemon.abort();
    Ok(())
}

#[tokio::test]
async fn ambiguous_or_unavailable_help_does_not_enable_hints() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let binary = temp.path().join("quip");
    assert!(!support::scheduled_wake(&binary).await);
    for body in [
        "echo 'Usage: quip deliver [--scheduled-wake-only]'",
        "echo 'Usage: quip deliver [--scheduled-wake]'; exit 1",
        "echo 'Usage: quip deliver [--scheduled-wake]'; /usr/bin/head -c 40000 /dev/zero",
        "echo 'Usage: quip deliver [--scheduled-wake]'; exec /bin/sleep 30",
        "echo 'Usage: quip send [--scheduled-wake]'",
        "echo 'description mentions --scheduled-wake'",
    ] {
        fs::write(&binary, format!("#!/bin/sh\n{body}\n"))?;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700))?;
        assert!(!support::scheduled_wake(&binary).await, "{body}");
    }
    Ok(())
}
