use super::*;
use futures_util::{FutureExt, SinkExt, StreamExt};
use std::os::unix::fs::PermissionsExt;
use tokio::net::UnixListener;
use tokio_tungstenite::tungstenite::Message;

fn bind(state: &mut Bindings, thread: &str) -> Result<String> {
    state.credential(
        "codex-mcp-client",
        &json!({"threadId":thread}),
        "gent_identity",
        &json!({}),
    )
}

fn server(instance: Uuid) -> Value {
    json!({"name":"gent","tools":{"gent_identity":{}},
        "toolListMeta":{"gent.link/catalogue":crate::mcp::native_catalogue(),
            "gent.link/connection":instance}})
}

// Run one independent host selection check. A call may begin, or a
// contender give up, while the incumbent is waiting for the host response.
async fn answer(
    listener: &UnixListener,
    thread: &str,
    servers: Value,
    before_reply: impl FnOnce(),
) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    let mut before_reply = Some(before_reply);
    while let Some(Ok(Message::Text(text))) = socket.next().await {
        let call: Value = serde_json::from_str(&text).unwrap();
        let response = match call["method"].as_str().unwrap() {
            "initialize" => json!({}),
            "initialized" => continue,
            "thread/loaded/list" => json!({"data":[thread]}),
            "mcpServerStatus/list" => {
                assert_eq!(call["params"]["threadId"], thread);
                assert_eq!(call["params"]["serverName"], "gent");
                before_reply.take().unwrap()();
                json!({"data":servers})
            }
            other => panic!("unexpected operation {other}"),
        };
        socket
            .send(Message::Text(
                json!({"id":call["id"],"result":response})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        if before_reply.is_none() {
            return;
        }
    }
    panic!("missing status request");
}

#[tokio::test]
async fn only_selected_live_waiter_gets_an_idle_thread_and_last_release_retires_wakes() {
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    config::initialize(home.path(), "fixture").unwrap();
    let socket = home.path().join("host.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    let mut owner = Bindings::new(home.path(), Host::Codex).unwrap();
    let registry = owner.enable_wake(home.path(), &socket).unwrap();
    owner.connection = Some(Connection::new(&owner.folder, &registry.endpoint));
    let stop = owner.retirement().unwrap();
    let a = Uuid::now_v7().to_string();
    let b = Uuid::now_v7().to_string();
    let first = bind(&mut owner, &a).unwrap();
    let second = bind(&mut owner, &b).unwrap();
    let mut next = Bindings::new(home.path(), Host::Codex).unwrap();
    next.enable_wake(home.path(), &socket).unwrap();
    next.connection = Some(Connection::new(&owner.folder, &registry.endpoint));
    let candidate = next.connection.as_ref().unwrap();
    let selected = server(candidate.instance);
    let signal = candidate.signal.clone();
    let owner = Mutex::new(owner);
    let probe = || consider(&owner, &registry, &signal);
    let path = |thread| {
        next.folder
            .join(format!("{}.key", session_key(thread, None)))
    };
    let (key, sibling) = (path(&a), path(&b));
    let lock = binding::sidecar(&key, ".binding.lock");
    let inode = |path: &Path| fs::metadata(path).unwrap().ino();
    let original = (inode(&key), inode(&lock));
    let meta = json!({"threadId":a});
    let request = || candidate.request(&key, &meta).unwrap().unwrap();
    let waiting = request();
    let guard = || owner.lock().unwrap().codex_call_guard(&meta).unwrap();
    let call = guard();
    assert!(!probe().await.unwrap());
    drop(call);
    for servers in [
        json!([server(Uuid::new_v4())]),
        json!([selected, selected]),
        json!([]),
    ] {
        let (result, ()) = tokio::join!(probe(), answer(&listener, &a, servers, || {}));
        assert!(result.is_err());
    }
    let mut inflight = None;
    let (result, ()) = tokio::join!(
        probe(),
        answer(&listener, &a, json!([selected]), || inflight =
            Some(guard()))
    );
    assert!(!result.unwrap());
    drop(inflight);
    let (result, ()) = tokio::join!(
        probe(),
        answer(&listener, &a, json!([selected]), || drop(waiting))
    );
    assert!(result.is_err());
    assert!(lock_for(&lock, Duration::ZERO).is_err_and(|e| busy(&e)));
    assert!(lock_for(&key, Duration::ZERO).is_err_and(|e| busy(&e)));

    let waiting = request();
    let (result, ()) = tokio::join!(probe(), answer(&listener, &a, json!([selected]), || {}));
    assert!(!result.unwrap());
    drop(waiting);
    assert!(stop.notified().now_or_never().is_none());
    assert!(bind(&mut owner.lock().unwrap(), &a).is_err());
    assert!(bind(&mut owner.lock().unwrap(), &b).unwrap() == second);
    let waiting = candidate
        .request(&sibling, &json!({"threadId":b}))
        .unwrap()
        .unwrap();
    assert!(bind(&mut next, &a).unwrap() == first);
    assert_eq!((inode(&key), inode(&lock)), original);
    let (result, ()) = tokio::join!(probe(), answer(&listener, &b, json!([selected]), || {}));
    assert!(result.unwrap());
    drop(waiting);
    assert!(stop.notified().now_or_never().is_some());
    assert!(bind(&mut next, &b).unwrap() == second);
    assert!(bind(&mut owner.lock().unwrap(), &Uuid::now_v7().to_string()).is_err());
}
