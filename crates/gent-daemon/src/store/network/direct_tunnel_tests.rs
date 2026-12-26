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
    assert_eq!(status(&human), "off");
    edit(set(Scope::ChatNode, "*", false))?;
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
        tunnel::resize(&mut stream, 41, 110).await?;
        tunnel::input(&mut stream, b"stty size; exit 7\n").await?;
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
        let (_, mut stream) = tunnel::connect(home, login(&pair.keys[0], true, open())).await?;
        assert!(matches!(
            tunnel::output(&mut stream).await?,
            Output::Bytes(_)
        ));
        manage(set(Scope::Chat, &pair.agents[0], false))?;
        assert!(tunnel::output(&mut stream).await.is_err());
        Ok(Value::Null)
    });
    timeout(Duration::from_secs(6), revoke).await??;
    Ok(())
}
