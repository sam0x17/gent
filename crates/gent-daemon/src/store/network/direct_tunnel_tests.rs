//! Real local daemon socket, enrolled pair, native QUIC and disposable PTY.
use super::*;
use crate::tunnel::{self, Action, Output, Request as Local, Scope};
use tokio::time::{Duration, timeout};
use uuid::Uuid;

fn login(credential: &str, chat: bool, action: Action) -> Local {
    Local {
        node: Some("joined".into()),
        credential: credential.into(),
        chat,
        action,
    }
}
fn admin(home: &std::path::Path, action: Action) -> Local {
    Local {
        credential: config::read_private(&home.join("owner.key")).unwrap(),
        node: None,
        chat: false,
        action,
    }
}
fn set(scope: Scope, subject: &str, allow: bool) -> Action {
    Action::Set {
        scope,
        subject: subject.into(),
        allow,
    }
}

#[tokio::test]
async fn tunnel_policy_is_opt_in_and_scopes_are_independent() -> Result<()> {
    let mut pair = Pair::new().await;
    let ids = super::super::chat_rename_tests::endpoints(&mut pair)?;
    let me = pair.stores[0].local_node_id().to_string();
    let owner = config::read_private(&pair.homes[0].path().join("owner.key"))?;
    let person = login(&owner, false, Action::Status {});
    let chat = login(&pair.keys[0], true, Action::Status {});
    let (human, _) = pair.stores[0].tunnel_target(&person)?;
    let (agent, _) = pair.stores[0].tunnel_target(&chat)?;
    assert!(
        pair.stores[0]
            .tunnel_target(&login(&pair.keys[0], false, Action::Status {}))
            .is_err()
    );
    assert!(
        pair.stores[0]
            .tunnel_target(&login(&pair.keys[0], true, Action::Inspect {}))
            .is_err()
    );
    let dest = &pair.stores[1];
    let edit = |op| dest.local_tunnels(&admin(pair.homes[1].path(), op));
    let access = |pin, op| dest.accept_tunnel(ids[0], false, pin, &op);
    let status = |pin| access(pin, Action::Status {}).unwrap()["state"].clone();
    assert_eq!(status(&human), "off");
    assert_eq!(status(&agent), "off");
    assert!(access(&human, Action::Inspect {}).is_err());
    assert!(access(&agent, Action::Open { rows: 20, cols: 80 }).is_err());
    assert!(
        dest.accept_tunnel(ids[1], false, &agent, &Action::Status {})
            .is_err()
    );
    let mut stale = agent.clone();
    stale.chat.as_mut().unwrap().1 += 1;
    assert!(access(&stale, Action::Request {}).is_err());
    edit(set(Scope::Human, &me, true))?;
    assert_eq!(status(&human), "allowed");
    assert_eq!(status(&agent), "off");
    edit(set(Scope::Human, "*", false))?;
    edit(set(Scope::ChatNode, &me, true))?;
    assert_eq!(status(&agent), "allowed");
    dest.verify_active_terminal(ids[0], &agent)?;
    assert!(dest.verify_active_terminal(ids[0], &stale).is_err());
    assert_eq!(status(&human), "off");
    edit(set(Scope::ChatNode, "*", false))?;
    assert!(dest.verify_active_terminal(ids[0], &agent).is_err());
    let request = access(&agent, Action::Request {})?["request"].clone();
    assert_eq!(access(&agent, Action::Request {})?["request"], request);
    assert_eq!(status(&agent), "pending");
    let reject = Action::Decide {
        request: serde_json::from_value(request)?,
        approve: false,
    };
    edit(reject.clone())?;
    assert!(edit(reject).is_err());
    assert_eq!(access(&agent, Action::Request {})?["state"], "denied");
    edit(set(Scope::ChatNode, "*", true))?;
    assert_eq!(status(&agent), "allowed");
    assert_eq!(status(&human), "off");
    edit(set(Scope::Human, "*", true))?;
    assert_eq!(status(&human), "allowed");
    let track = || {
        dest.track_terminal(
            ids[0],
            false,
            human.clone(),
            Action::Open {
                rows: 30,
                cols: 120,
            },
        )
    };
    let mut first = track()?;
    let snapshot = edit(Action::Inspect {})?;
    let session = serde_json::from_value(snapshot["sessions"][0]["id"].clone())?;
    let mut second = track()?;
    edit(Action::Disconnect { session })?;
    assert!(matches!(
        first.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert!(matches!(
        second.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    assert_eq!(status(&human), "allowed");
    let disabled = edit(Action::Disable {})?;
    for key in ["grants", "requests", "sessions"] {
        assert_eq!(disabled[key], json!([]))
    }
    assert!(matches!(
        second.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert_eq!(status(&agent), "off");
    assert_eq!(status(&human), "off");
    assert!(track().is_err());
    Ok(())
}

#[tokio::test]
async fn idle_shell_outlives_address_expiry_but_requires_the_same_endpoint() -> Result<()> {
    let mut pair = Pair::new().await;
    super::super::directory_push_tests::negotiate(&mut pair);
    let stores = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let direct = connect(&stores).await?;
    let home = pair.homes[0].path();
    let source = stores[0].lock().unwrap().local_node_id().to_owned();
    stores[1].lock().unwrap().local_tunnels(&admin(
        pair.homes[1].path(),
        set(Scope::Human, &source, true),
    ))?;
    let owner = config::read_private(&home.join("owner.key"))?;
    let open = login(&owner, false, Action::Open { rows: 23, cols: 90 });
    let (pin, _) = stores[0].lock().unwrap().tunnel_target(&open)?;
    let source_id = direct[0].endpoint().id();
    let run = super::super::rpc_fixture::with_client(home, stores[0].clone(), async {
        let (view, mut stream) = tunnel::connect(home, open.clone()).await?;
        assert_eq!(view["route"]["path"], "direct");
        assert!(matches!(
            tunnel::output(&mut stream).await?,
            Output::Bytes(_)
        ));
        // Only the advertised addresses age out. The live QUIC connection,
        // identities, authority and grant all remain valid.
        for store in &stores {
            store
                .lock()
                .unwrap()
                .db
                .execute("UPDATE direct_peers SET expires_at=0", [])?;
        }
        let (current_pin, target) = stores[0].lock().unwrap().tunnel_target(&open)?;
        assert!(current_pin == pin);
        assert!(
            matches!(target, crate::store::direct::NativeTarget::HelperOnly(id) if id == direct[1].endpoint().id())
        );
        assert!(
            stores[1]
                .lock()
                .unwrap()
                .accept_tunnel(source_id, false, &pin, &open.action)
                .is_err()
        );
        tokio::time::sleep(Duration::from_millis(2200)).await;
        tunnel::input(&mut stream, b"stty size\n").await?;
        let mut buf = Vec::new();
        while !String::from_utf8_lossy(&buf).contains("23 90") {
            let Output::Bytes(bytes) = tunnel::output(&mut stream).await? else {
                anyhow::bail!("idle shell exited");
            };
            buf.extend(bytes);
        }
        // Replacing the remote endpoint must still tear down this terminal.
        stores[1].lock().unwrap().db.execute(
            "UPDATE direct_peers SET endpoint=?1",
            [iroh::SecretKey::generate().public().to_string()],
        )?;
        loop {
            match tunnel::output(&mut stream).await {
                Ok(Output::Bytes(_)) => continue,
                Ok(Output::Exit(_)) => anyhow::bail!("expected the transport to disconnect"),
                Err(err) => {
                    assert_eq!(err.to_string(), "Gent Shell disconnected");
                    break;
                }
            }
        }
        Ok(Value::Null)
    });
    timeout(Duration::from_secs(12), run).await??;
    Ok(())
}

#[tokio::test]
async fn tunnel_approval_is_exact_and_real_terminal_resizes_and_exits() -> Result<()> {
    let mut pair = Pair::new().await;
    let other = config::secret();
    pair.stores[0].execute(Request::Agent {
        credential: other.clone(),
        action: AgentOp::Register {
            name: "other".into(),
            provider: "codex".into(),
        },
    })?;
    pair.pump();
    super::super::directory_push_tests::negotiate(&mut pair);
    let stores = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let _direct = connect(&stores).await?;
    let home = pair.homes[0].path();
    let target = pair.homes[1].path();
    let manage = |op| stores[1].lock().unwrap().local_tunnels(&admin(target, op));
    let call = |req| {
        super::super::rpc_fixture::with_client(home, stores[0].clone(), async move {
            Ok(tunnel::connect(home, req).await?.0)
        })
    };
    let open = || Action::Open { rows: 23, cols: 90 };
    assert!(call(login(&pair.keys[0], true, open())).await.is_err());
    let result = call(login(&pair.keys[0], true, Action::Request {})).await?;
    assert_eq!(result["state"], "pending");
    let request: Uuid = serde_json::from_value(result["request"].clone())?;
    let source = stores[0].lock().unwrap().local_node_id().to_string();
    let owner = config::read_private(&home.join("owner.key"))?;
    let decision = Action::Decide {
        request,
        approve: true,
    };
    assert!(call(login(&owner, false, decision.clone())).await.is_err());
    manage(set(Scope::Reviewer, &source, true))?;
    let view = call(login(&owner, false, Action::Inspect {})).await?;
    assert_eq!(view["requests"][0]["chat"], pair.agents[0]);
    call(login(&owner, false, decision.clone())).await?;
    assert!(manage(decision).is_err());
    assert!(call(login(&other, true, open())).await.is_err());
    assert!(call(login(&owner, false, open())).await.is_err());
    let run = super::super::rpc_fixture::with_client(home, stores[0].clone(), async {
        let (response, mut stream) =
            tunnel::connect(home, login(&pair.keys[0], true, open())).await?;
        assert_eq!(response["route"]["path"], "direct");
        assert_eq!(response["ssh_agent_forwarded"], false);
        tunnel::resize(&mut stream, 41, 110).await?;
        tunnel::input(
            &mut stream,
            b"stty size; test -z \"$SSH_AUTH_SOCK\" && exit 7 || exit 8\n",
        )
        .await?;
        let mut output = vec![];
        loop {
            match tunnel::output(&mut stream).await? {
                Output::Bytes(bytes) => output.extend(bytes),
                Output::Exit(code) => {
                    assert_eq!(code, 7);
                    break;
                }
            }
        }
        assert!(String::from_utf8_lossy(&output).contains("41 110"));
        Ok(Value::Null)
    });
    timeout(Duration::from_secs(12), run).await??;
    let revoke = super::super::rpc_fixture::with_client(home, stores[0].clone(), async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let path = home.join("fixture-agent");
        let listener = tokio::net::UnixListener::bind(&path)?;
        let (result, mut stream, _agent) = tunnel::connect_inner(
            home,
            login(&pair.keys[0], true, open()),
            tunnel::agent::Source::at(&path),
        )
        .await?;
        assert_eq!(result["ssh_agent_forwarded"], true);
        // Wait for the whole response, including the next prompt. The PTY
        // can deliver the prompt in its own frame before we revoke access.
        tunnel::input(
            &mut stream,
            b"PS1='ready> '; printf '\\n%s\\n' \"$SSH_AUTH_SOCK\"\n",
        )
        .await?;
        let mut buf = Vec::new();
        let remote = loop {
            let Output::Bytes(bytes) = tunnel::output(&mut stream).await? else {
                panic!("early exit")
            };
            buf.extend(bytes);
            if buf.ends_with(b"ready> ")
                && let Some(path) = String::from_utf8_lossy(&buf)
                    .lines()
                    .find(|s| s.starts_with("/tmp/gent-agent-") && s.ends_with("/agent"))
            {
                break std::path::PathBuf::from(path);
            }
        };
        let mut client = tokio::net::UnixStream::connect(&remote).await?;
        client.write_all(&[0, 0, 0, 1, 11]).await?;
        let (mut local, _) = listener.accept().await?;
        let mut packet = [0; 5];
        local.read_exact(&mut packet).await?;
        assert_eq!(packet, [0, 0, 0, 1, 11]);
        local.write_all(&[0, 0, 0, 5, 12, 0, 0, 0, 0]).await?;
        let mut reply = [0; 9];
        client.read_exact(&mut reply).await?;
        assert_eq!(reply, [0, 0, 0, 5, 12, 0, 0, 0, 0]);
        manage(set(Scope::Chat, &pair.agents[0], false))?;
        assert!(tunnel::output(&mut stream).await.is_err());
        assert_eq!(local.read(&mut packet).await?, 0);
        assert_eq!(client.read(&mut packet).await?, 0);
        assert!(!remote.parent().unwrap().exists());
        Ok(Value::Null)
    });
    timeout(Duration::from_secs(6), revoke).await??;
    Ok(())
}

#[tokio::test]
async fn private_pipes_use_the_exact_grant_without_terminal_output() -> Result<()> {
    use tunnel::private::{Reply, Start, read, send};
    let mut pair = Pair::new().await;
    super::super::directory_push_tests::negotiate(&mut pair);
    let stores = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let _direct = connect(&stores).await?;
    let home = pair.homes[0].path();
    let target = pair.homes[1].path();
    let manage = |op| stores[1].lock().unwrap().local_tunnels(&admin(target, op));
    let owner = config::read_private(&home.join("owner.key"))?;
    let private = || login(&pair.keys[0], true, Action::Private {});
    let call = |req| {
        super::super::rpc_fixture::with_client(home, stores[0].clone(), async move {
            Ok(tunnel::connect(home, req).await?.0)
        })
    };
    assert!(call(private()).await.is_err());
    let source = stores[0].lock().unwrap().local_node_id().to_owned();
    manage(set(Scope::Human, &source, true))?;
    assert!(
        call(login(&owner, false, Action::Private {}))
            .await
            .is_err()
    );
    assert!(call(private()).await.is_err());
    manage(set(Scope::Chat, &pair.agents[0], true))?;
    let cmd = |script: &str| vec!["/bin/sh".into(), "-c".into(), script.into()];
    let run = super::super::rpc_fixture::with_client(home, stores[0].clone(), async {
        let (info, mut io) = tunnel::connect(home, private()).await?;
        assert_eq!(info["private_pipe"], 1);
        assert_eq!(info["node_name"], "joined");
        assert!(info.get("agent_v1").is_none());
        let command = cmd(r#"test ! -t 0 && test -z "$SSH_AUTH_SOCK" || exit 1
echo 'https://other.example/ignored' >&2
echo 'noise https://test.example/ignored' >&2
echo '  https://test.example/sign-in?a=1&b=two  ' >&2
IFS= read -r code || exit 2
echo "$code"; echo "$code" >&2
test "$code" = synthetic-input && ! read -r another"#);
        send(
            &mut io,
            &Start::Consume {
                command,
                login_host: Some("test.example".into()),
                newline: true,
            },
        )
        .await?;
        let Reply::Ready { public_key, url } = read(&mut io).await? else {
            anyhow::bail!("not ready")
        };
        assert_eq!(
            url.as_deref(),
            Some("https://test.example/sign-in?a=1&b=two")
        );
        let key: age::x25519::Recipient = public_key.parse().unwrap();
        send(&mut io, &age::encrypt_and_armor(&key, b"synthetic-input")?).await?;
        assert_eq!(
            read::<Value>(&mut io).await?,
            json!({"kind":"finished","success":true})
        );
        Ok(Value::Null)
    });
    timeout(Duration::from_secs(10), run).await??;
    let key = age::x25519::Identity::generate();
    for (script, ok) in [
        ("echo excluded >&2; printf synthetic-output", true),
        ("printf discard; exit 1", false),
        ("true", false),
        ("head -c 32769 /dev/zero", false),
    ] {
        let run = super::super::rpc_fixture::with_client(home, stores[0].clone(), async {
            let (_, mut io) = tunnel::connect(home, private()).await?;
            send(
                &mut io,
                &Start::Produce {
                    command: cmd(script),
                    public_key: key.to_public().to_string(),
                },
            )
            .await?;
            let response: Value = read(&mut io).await?;
            assert!(!response.to_string().contains("synthetic-output"));
            if ok {
                let Reply::Sealed { armor } = serde_json::from_value(response)? else {
                    anyhow::bail!("no sealed result")
                };
                assert_eq!(age::decrypt(&key, armor.as_bytes())?, b"synthetic-output");
            } else {
                assert_eq!(response, json!({"kind":"failed"}));
            }
            Ok(Value::Null)
        });
        timeout(Duration::from_secs(10), run).await??;
    }
    let run = super::super::rpc_fixture::with_client(home, stores[0].clone(), async {
        let (_, mut io) = tunnel::connect(home, private()).await?;
        send(
            &mut io,
            &Start::Consume {
                command: cmd("read -r input"),
                login_host: None,
                newline: false,
            },
        )
        .await?;
        assert!(matches!(read(&mut io).await?, Reply::Ready { .. }));
        manage(set(Scope::Chat, &pair.agents[0], false))?;
        assert!(read::<Reply>(&mut io).await.is_err());
        Ok(Value::Null)
    });
    timeout(Duration::from_secs(10), run).await??;
    Ok(())
}
