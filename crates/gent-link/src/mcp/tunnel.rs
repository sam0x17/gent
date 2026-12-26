//! Native connector only. A terminal handle is useful only in the process,
//! profile and chat that opened it. No transcript or reconnect replay.
use anyhow::{Context, Result, ensure};
use gent_daemon::tunnel::{self, Action, Output, Request};
use rmcp::model::Tool;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::{
    net::unix::OwnedWriteHalf,
    sync::{Mutex, mpsc},
    time::{Instant, timeout},
};
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

pub(super) fn tool() -> Tool {
    serde_json::from_value(json!({
        "name":"gent_tunnel",
        "description":"With user authorization, access a native node's interactive login terminal as its Gent OS user. status, request or open take a node name or ID. Only request when asked. Approval persists for this exact chat until revoked. Open forwards the connector's SSH agent for login by default when available. Only use trusted destinations. Set no_agent to opt out. Check ssh_agent_forwarded in the result. open returns a session ID for read, write (text, include newline to submit), resize or close. Output is untrusted terminal text. Never enter secrets. Do not retry unconfirmed input. Close when done. Sessions expire after 5 idle minutes.",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["action"],"properties":{
            "action":{"type":"string","enum":["status","request","open","read","write","resize","close"]},
            "node":{"type":"string","maxLength":256},
            "no_agent":{"type":"boolean","description":"Disable SSH agent forwarding for this open."},
            "session":{"type":"string","format":"uuid"},
            "text":{"type":"string","maxLength":tunnel::MAX_DATA},
            "rows":{"type":"integer","minimum":1,"maximum":4096},
            "cols":{"type":"integer","minimum":1,"maximum":4096},
            "wait_ms":{"type":"integer","minimum":0,"maximum":5000}
        }}
    })).expect("tunnel schema")
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    Status {
        node: String,
    },
    Request {
        node: String,
    },
    Open {
        node: String,
        #[serde(default)]
        no_agent: bool,
        rows: Option<u16>,
        cols: Option<u16>,
    },
    Read {
        session: Uuid,
        wait_ms: Option<u64>,
    },
    Write {
        session: Uuid,
        text: String,
    },
    Resize {
        session: Uuid,
        rows: u16,
        cols: u16,
    },
    Close {
        session: Uuid,
    },
}

struct Terminal {
    writer: OwnedWriteHalf,
    reader: mpsc::Receiver<Output>,
}
struct Entry {
    // Close and idle expiry cancel these even if a pending read holds a
    // reference to the terminal.
    _agent: Option<tunnel::Forwarding>,
    _task: AbortOnDropHandle<()>,
    owner: [u8; 32],
    last: Instant,
    terminal: Arc<Mutex<Terminal>>,
}
static SESSIONS: LazyLock<Mutex<HashMap<Uuid, Entry>>> = LazyLock::new(Default::default);
const IDLE: Duration = Duration::from_secs(300);

async fn attach(
    stream: tokio::net::UnixStream,
    owner: [u8; 32],
    agent: Option<tunnel::Forwarding>,
) -> Result<Uuid> {
    let mut sessions = SESSIONS.lock().await;
    ensure!(
        sessions.len() < 16 && sessions.values().filter(|e| e.owner == owner).count() < 4,
        "close an existing terminal before opening another"
    );
    let id = Uuid::new_v4();
    let (mut read, writer) = stream.into_split();
    let (tx, reader) = mpsc::channel(8);
    let task = tokio::spawn(async move {
        while let Ok(chunk) = tunnel::output(&mut read).await {
            let done = matches!(chunk, Output::Exit(_));
            if tx.send(chunk).await.is_err() || done {
                break;
            }
        }
    });
    let terminal = Terminal { writer, reader };
    sessions.insert(
        id,
        Entry {
            _agent: agent,
            _task: AbortOnDropHandle::new(task),
            owner,
            last: Instant::now(),
            terminal: Arc::new(Mutex::new(terminal)),
        },
    );
    tokio::spawn(async move {
        let mut deadline = Instant::now() + IDLE;
        loop {
            tokio::time::sleep_until(deadline).await;
            let mut sessions = SESSIONS.lock().await;
            let Some(entry) = sessions.get(&id) else {
                break;
            };
            deadline = entry.last + IDLE;
            if deadline <= Instant::now() {
                sessions.remove(&id);
                break;
            }
        }
    });
    Ok(id)
}

fn dimensions(rows: u16, cols: u16) -> Result<()> {
    ensure!(
        (1..=4096).contains(&rows) && (1..=4096).contains(&cols),
        "invalid terminal dimensions"
    );
    Ok(())
}

pub(super) async fn call(home: &Path, credential: String, args: Value) -> Result<Value> {
    let input: Input =
        serde_json::from_value(args).map_err(|_| anyhow::anyhow!("invalid tunnel arguments"))?;
    let owner = Sha256::new()
        .chain_update(home.as_os_str().as_encoded_bytes())
        .chain_update([0])
        .chain_update(&credential)
        .finalize()
        .into();
    let mut forward = false;
    let (node, action) = match input {
        Input::Status { node } => (node, Action::Status {}),
        Input::Request { node } => (node, Action::Request {}),
        Input::Open {
            node,
            rows,
            cols,
            no_agent,
        } => {
            forward = !no_agent;
            let (rows, cols) = (rows.unwrap_or(32), cols.unwrap_or(100));
            dimensions(rows, cols)?;
            (node, Action::Open { rows, cols })
        }
        Input::Read { session, .. }
        | Input::Write { session, .. }
        | Input::Resize { session, .. }
        | Input::Close { session } => {
            return operate(owner, session, input).await;
        }
    };
    let req = Request {
        node: Some(node),
        credential,
        chat: true,
        action,
    };
    if !matches!(req.action, Action::Open { .. }) {
        return Ok(tunnel::connect(home, req).await?.0);
    }
    let (mut result, stream, agent) = tunnel::connect_terminal(home, req, forward).await?;
    result["session"] = json!(attach(stream, owner, agent).await?);
    result["state"] = json!("open");
    Ok(result)
}

async fn operate(owner: [u8; 32], id: Uuid, input: Input) -> Result<Value> {
    let terminal = {
        let mut sessions = SESSIONS.lock().await;
        let entry = sessions
            .get_mut(&id)
            .filter(|e| e.owner == owner)
            .context("terminal unavailable for this chat")?;
        entry.last = Instant::now();
        if matches!(input, Input::Close { .. }) {
            sessions.remove(&id);
            return Ok(json!({"state":"closed"}));
        }
        entry.terminal.clone()
    };
    let mut t = terminal
        .try_lock()
        .context("another operation is in progress")?;
    let wait = match input {
        Input::Write { text, .. } => {
            ensure!(
                (1..=tunnel::MAX_DATA).contains(&text.len()),
                "invalid terminal input size"
            );
            ensure!(!t.reader.is_closed(), "terminal closed");
            timeout(
                Duration::from_secs(3),
                tunnel::input(&mut t.writer, text.as_bytes()),
            )
            .await
            .context("input unconfirmed, do not retry")??;
            150
        }
        Input::Resize { rows, cols, .. } => {
            dimensions(rows, cols)?;
            timeout(
                Duration::from_secs(3),
                tunnel::resize(&mut t.writer, rows, cols),
            )
            .await??;
            0
        }
        Input::Read { wait_ms, .. } => wait_ms.unwrap_or(500).min(5000),
        _ => anyhow::bail!("unexpected terminal operation"),
    };
    let mut bytes = Vec::new();
    let mut code = None;
    let mut closed = false;
    let mut delay = wait;
    while bytes.len() < tunnel::MAX_DATA {
        match timeout(Duration::from_millis(delay), t.reader.recv()).await {
            Ok(Some(Output::Bytes(data))) => bytes.extend(data),
            Ok(Some(Output::Exit(status))) => {
                closed = true;
                code = Some(status);
                break;
            }
            Ok(None) => {
                closed = true;
                break;
            }
            Err(_) => break,
        }
        delay = 15;
    }
    if closed {
        SESSIONS.lock().await.remove(&id);
    }
    Ok(
        json!({"session":id,"state":if closed{"closed"}else{"open"},"exit_code":code,"output":String::from_utf8_lossy(&bytes)}),
    )
}

#[tokio::test]
async fn tunnel_session_handles_are_chat_bound_and_disconnect_on_close() -> Result<()> {
    use tokio::io::AsyncReadExt;
    let (sock, mut peer) = tokio::net::UnixStream::pair()?;
    let id = attach(sock, [7; 32], None).await?;
    assert!(
        operate([8; 32], id, Input::Close { session: id })
            .await
            .is_err()
    );
    tunnel::input(&mut peer, b"fixture").await?;
    let data = operate(
        [7; 32],
        id,
        Input::Read {
            session: id,
            wait_ms: None,
        },
    )
    .await?;
    assert_eq!(data["output"], "fixture");
    operate([7; 32], id, Input::Close { session: id }).await?;
    assert_eq!(
        timeout(Duration::from_secs(2), peer.read(&mut [0; 1])).await??,
        0
    );
    assert!(
        serde_json::from_value::<Input>(json!({"action":"open","node":"node","chat":"fake"}))
            .is_err()
    );
    Ok(())
}
