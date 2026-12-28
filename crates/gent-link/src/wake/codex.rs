//! Opt-in attachment to an existing local Codex server. Never starts a server,
//! resumes a thread, overrides its settings, or answers host approval requests.
use crate::integration::{Bindings, wake::Registry};
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use gent_protocol::{AgentOp, Request, wake::WakeTarget};
use serde_json::{Value, json};
use std::{
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::UnixStream;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::WebSocketConfig},
};

const RPC_TIMEOUT: Duration = Duration::from_secs(10);

mod babysit;
mod daemon;
pub(crate) use daemon::maintain_babysitter;
mod diagnostic;
pub(crate) use diagnostic::diagnose_thread;
mod direct;
pub(crate) mod fresh;
mod ordinary;
pub(crate) mod recovery;
pub(crate) mod standalone;

/// Owner diagnostic only. Initialization and a bounded list never load a thread
/// or submit input; returning a count avoids exporting unrelated conversation IDs.
pub(crate) async fn inspect(socket: &Path) -> Result<Value> {
    let mut host = Host::connect(socket).await?;
    let (threads, next) = host.loaded(None).await?;
    Ok(json!({"connected":true,"loaded_threads_on_page":threads.len(),"has_more":next.is_some()}))
}

pub(crate) struct Runner(tokio::task::JoinHandle<()>);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sweep {
    WakeOnly,
    GoalsOnly,
    WakeAndGoals,
}

#[derive(Default)]
struct Attached {
    wake: Option<std::fs::File>,
    goals: Option<std::fs::File>,
}

impl Attached {
    fn work(&mut self, registry: &Registry, home: &Path) -> Result<Option<Sweep>> {
        if self.wake.is_none() {
            self.wake = registry.coordinator()?;
        }
        let goals = self.inspect_goals(registry, home);
        match (self.wake.is_some(), goals) {
            (true, Ok(true)) => Ok(Some(Sweep::WakeAndGoals)),
            // A Babysitter opt-out or election failure must preserve inbox delivery.
            (true, _) => Ok(Some(Sweep::WakeOnly)),
            (false, goals) => Ok(goals?.then_some(Sweep::GoalsOnly)),
        }
    }

    fn inspect_goals(&mut self, registry: &Registry, home: &Path) -> Result<bool> {
        if !babysitter_running(home)? {
            self.goals = None;
        } else if self.goals.is_none() {
            self.goals = registry.attached_babysitter()?;
        }
        // Keep this probe out of the host sweep. The daemon can take ownership
        // even while a standalone fallback is waiting on a slow host.
        Ok(self.goals.is_some() && registry.daemon_babysitter()?.is_some())
    }
}

fn babysitter_running(home: &Path) -> Result<bool> {
    Ok(!home.join("babysitter-disabled").try_exists()?
        || gent_daemon::config::ordinary_babysitter_enabled(home)?)
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.0.abort();
    }
}
impl Runner {
    pub(crate) fn start(
        home: PathBuf,
        socket: PathBuf,
        bindings: Arc<Mutex<Bindings>>,
    ) -> Result<Self> {
        ensure!(
            socket.is_absolute(),
            "Codex wake socket path must be absolute"
        );
        let registry = bindings
            .lock()
            .expect("host bindings lock poisoned")
            .enable_wake(&home, &socket)?;
        let mut attached = Attached::default();
        let retired = bindings
            .lock()
            .expect("host bindings lock poisoned")
            .retirement();
        Ok(Self::spawn(
            home,
            registry,
            retired,
            move |registry, home| attached.work(registry, home),
        ))
    }

    fn spawn(
        home: PathBuf,
        registry: Registry,
        retired: Option<Arc<tokio::sync::Notify>>,
        mut work: impl FnMut(&Registry, &Path) -> Result<Option<Sweep>> + Send + 'static,
    ) -> Self {
        Self(tokio::spawn(async move {
            let mut unavailable = false;
            let mut cursor = None;
            loop {
                let result = async {
                    if let Some(mode) = work(&registry, &home)? {
                        sweep(&home, &registry, &mut cursor, mode).await?;
                    }
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                if result.is_err() && !unavailable {
                    eprintln!(
                        "Gent: Codex endpoint unavailable or submission uncertain. Inbox polling remains available."
                    );
                }
                unavailable = result.is_err();
                // Finish the current sweep before dropping the endpoint leases.
                // A replacement uses the same election as an ordinary reconnect.
                let delay = tokio::time::sleep(Duration::from_secs(5));
                if let Some(signal) = &retired {
                    tokio::select! {
                        _ = signal.notified() => return,
                        _ = delay => (),
                    }
                } else {
                    delay.await;
                }
            }
        }))
    }
}

async fn agent(home: &Path, credential: &str, action: AgentOp) -> Result<Value> {
    tokio::time::timeout(
        RPC_TIMEOUT,
        gent_daemon::request(
            home,
            Request::Agent {
                credential: credential.into(),
                action,
            },
        ),
    )
    .await
    .context("Gent RPC timed out")?
}

async fn sweep(
    home: &Path,
    registry: &Registry,
    cursor: &mut Option<String>,
    mode: Sweep,
) -> Result<()> {
    gent_daemon::recovery::ensure_active(home)?;
    let socket = &registry.endpoint;
    let mut host = Host::connect(socket).await?;
    // Cursors belong to the host session. Start over if the host rejects one after a restart.
    let (threads, next) = host.loaded(cursor.take().as_deref()).await?;
    *cursor = next;
    drop(host);
    let mut failed = false;
    for thread in threads {
        // A stale or unavailable conversation must not starve other bindings.
        match registry.credential(&thread) {
            Ok(Some(credential)) => {
                if mode != Sweep::GoalsOnly {
                    failed |= dispatch(home, registry, &thread, &credential, None)
                        .await
                        .is_err();
                }
                if mode != Sweep::WakeOnly {
                    if gent_daemon::config::ordinary_babysitter_enabled(home).unwrap_or(false) {
                        failed |= ordinary::inspect(home, registry, &thread, &credential)
                            .await
                            .is_err()
                            && mode == Sweep::GoalsOnly;
                    }
                    let inspection = babysit::inspect(home, socket, &thread, &credential).await;
                    // Older servers may support inbox delivery without a goal API.
                    failed |= mode == Sweep::GoalsOnly && inspection.is_err();
                }
            }
            Ok(None) => {}
            Err(_) => failed = true,
        }
    }
    ensure!(
        !failed,
        "one or more Codex operations unavailable or uncertain"
    );
    Ok(())
}

/// The MCP coordinator owns new input. After it detaches, the daemon may
/// collect a result only for the exact submitted relay on a managed binding.
pub(crate) async fn catch_up(
    home: &Path,
    socket: &Path,
    thread: &str,
    recipient: &str,
    fresh: bool,
    submitted_reply: Option<&str>,
) -> Result<()> {
    let registry = Registry::codex(home, socket)?;
    let attached = registry.coordinator()?.is_none();
    if attached && fresh {
        if let Some(credential) = registry.credential(thread)? {
            dispatch(home, &registry, thread, &credential, Some(recipient)).await?;
        }
    } else if !attached
        && let Some(message) = submitted_reply
        && let Some(credential) = registry.credential(thread)?
        && crate::integration::refresh::codex_sockets(home)?.contains(socket)
    {
        direct::collect(
            home,
            socket,
            thread,
            &credential,
            Some((recipient, message)),
        )
        .await?;
    }
    Ok(())
}

async fn dispatch(
    home: &Path,
    registry: &Registry,
    thread: &str,
    credential: &str,
    recipient: Option<&str>,
) -> Result<()> {
    dispatch_input(home, registry, thread, credential, Route::Direct(recipient)).await
}

/// The runner has verified the managed default endpoint and the live local CLI binding.
pub(super) async fn dispatch_standalone(
    home: &Path,
    registry: &Registry,
    thread: &str,
    credential: &str,
) -> Result<()> {
    dispatch_input(
        home,
        registry,
        thread,
        credential,
        Route::Standalone(standalone::managed_terminal),
    )
    .await
}

#[derive(Clone, Copy)]
enum Route<'a> {
    Direct(Option<&'a str>),
    /// Recheck the caller's live terminal and managed opt-in after asynchronous host reads.
    Standalone(fn(&Path, &Path) -> bool),
}

async fn dispatch_input(
    home: &Path,
    registry: &Registry,
    thread: &str,
    credential: &str,
    route: Route<'_>,
) -> Result<()> {
    let socket = &registry.endpoint;
    // The attached wake owner still collects receipts and relay replies. Catch-up
    // handles only new pending messages on a host state that older owners declined.
    let recovery = match route {
        Route::Direct(Some(_)) => Ok(()),
        Route::Direct(None) => direct::collect(home, socket, thread, credential, None).await,
        Route::Standalone(_) => collect_standalone(home, registry, thread, credential).await,
    };
    // Registration may still be in flight. Revoked or otherwise unavailable
    // agents leave the pending path without any external host operation.
    let Ok(pending) = agent(home, credential, AgentOp::WakePending).await else {
        return Ok(());
    };
    if let Route::Direct(Some(id)) = route
        && pending["agent"] != id
    {
        return Ok(());
    }
    let format = gent_protocol::wake::PromptFormat::negotiate(&pending);
    let pending = pending["pending"]
        .as_array()
        .context("invalid wake pending result")?;
    if pending.is_empty() {
        return recovery;
    }
    let mut host = Host::connect(socket).await?;
    let Some(ready) = host.ready_for(thread, route).await? else {
        return Ok(());
    };
    let catch_up = matches!(route, Route::Direct(Some(_)));
    if catch_up
        && (ready == InputReady::Normal
            || !crate::integration::refresh::codex_sockets(home)?.contains(socket))
    {
        return Ok(());
    }
    if let Route::Standalone(still_live) = route {
        // The queue need not be empty. Probe one entry for protocol support
        // before the durable claim, without walking other queued inputs.
        let page = host
            .rpc("thread/queue/list", json!({"threadId":thread,"limit":1}))
            .await?;
        ensure!(
            page["data"].as_array().is_some_and(|data| data.len() <= 1),
            "invalid Codex queue page"
        );
        if !still_live(home, socket) {
            return recovery;
        }
    }
    // One claim per agent per sweep. The daemon enforces durable budgets.
    let message = pending[0]["message_id"]
        .as_str()
        .context("invalid pending message")?;
    let attempt = uuid::Uuid::new_v4().to_string();
    let claim = agent(
        home,
        credential,
        format.for_message(&pending[0]).claim(
            message,
            &attempt,
            WakeTarget::Codex {
                thread_id: thread.into(),
            },
        ),
    )
    .await;
    let Ok(claim) = claim else { return Ok(()) };
    if claim["may_submit"] != true {
        return Ok(());
    }
    // Any cancellation, error or lost response beyond the committed claim
    // leaves evidence. No external submission is retried here.
    if ready != InputReady::Normal
        && (host.ready_for(thread, route).await?.as_ref() != Some(&ready)
            || registry.credential(thread)?.as_deref() != Some(credential)
            || (catch_up && !crate::integration::refresh::codex_sockets(home)?.contains(socket)))
    {
        return Ok(());
    }
    let checked = agent(
        home,
        credential,
        AgentOp::WakeDirectRead {
            message_id: message.into(),
            attempt_id: attempt.clone(),
            target: WakeTarget::Codex {
                thread_id: thread.into(),
            },
        },
    )
    .await?;
    if checked["eligible"] != true {
        return Ok(());
    }
    let delivery: gent_protocol::wake::WakeDelivery =
        serde_json::from_value(checked["delivery"].clone())?;
    let prompt = super::claimed_prompt(&delivery, &checked)?;
    let submission = match route {
        Route::Standalone(still_live) => {
            if !still_live(home, socket) {
                return recovery;
            }
            host.enqueue(thread, &attempt, &prompt).await?
        }
        Route::Direct(_) => host.submit(thread, &attempt, &prompt).await?,
    };
    agent(
        home,
        credential,
        AgentOp::WakeSubmitted {
            message_id: message.into(),
            attempt_id: attempt,
            submission_id: submission,
        },
    )
    .await?;
    recovery
}

async fn collect_standalone(
    home: &Path,
    registry: &Registry,
    thread: &str,
    credential: &str,
) -> Result<()> {
    let target = WakeTarget::Codex {
        thread_id: thread.into(),
    };
    let records = agent(home, credential, AgentOp::WakeDirectPending { target }).await?;
    if records["pending"]
        .as_array()
        .context("invalid direct wake list")?
        .is_empty()
    {
        return Ok(());
    }
    // A queue ID can differ from the eventual turn ID. The attached collector
    // already matches the stable client ID and prompt hash in persisted history.
    // Leave loaded threads to their attached sweep.
    let socket = &registry.endpoint;
    let mut host = Host::connect(socket).await?;
    if host.standalone_thread(thread).await? {
        drop(host);
        return direct::collect(home, socket, thread, credential, None).await;
    }
    Ok(())
}

/// Authenticate a local endpoint before any protocol data is sent.
pub(crate) async fn connect_socket(
    path: &Path,
    limit: usize,
) -> Result<WebSocketStream<UnixStream>> {
    // Codex uses a rendezvous symlink to a private socket. Resolve it, then
    // validate the endpoint and the connected OS peer, not a claimed UUID.
    let path = std::fs::canonicalize(path).context("Codex socket unavailable")?;
    let meta = std::fs::symlink_metadata(&path)?;
    let uid = rustix::process::geteuid().as_raw();
    ensure!(
        meta.file_type().is_socket() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "Codex socket must be private and owned by the current user"
    );
    let parent = std::fs::metadata(path.parent().context("missing socket parent")?)?;
    ensure!(
        parent.is_dir() && parent.uid() == uid && parent.mode() & 0o077 == 0,
        "Codex socket directory must be private and owned by the current user"
    );
    let stream = tokio::time::timeout(RPC_TIMEOUT, UnixStream::connect(path)).await??;
    ensure!(
        stream.peer_cred()?.uid() == uid,
        "Codex socket peer belongs to another user"
    );
    let config = WebSocketConfig::default()
        .max_message_size(Some(limit))
        .max_frame_size(Some(limit));
    let (socket, _) = tokio::time::timeout(
        RPC_TIMEOUT,
        tokio_tungstenite::client_async_with_config("ws://localhost/", stream, Some(config)),
    )
    .await??;
    Ok(socket)
}

#[derive(PartialEq)]
enum InputReady {
    Normal,
    StandaloneQueue,
    ProviderFailure {
        turn: uuid::Uuid,
        completed: i64,
        reason: gent_protocol::notifications::Failure,
    },
}

pub(crate) struct Host {
    socket: WebSocketStream<UnixStream>,
    sequence: u64,
}
impl Host {
    pub(crate) async fn has_loaded_thread(&mut self, thread: &str) -> Result<bool> {
        let mut cursor = None;
        for _ in 0..16 {
            let (threads, next) = self.loaded(cursor.as_deref()).await?;
            if threads.iter().any(|id| id == thread) {
                return Ok(true);
            }
            if next.is_none() {
                break;
            }
            cursor = next;
        }
        Ok(false)
    }

    async fn loaded(&mut self, cursor: Option<&str>) -> Result<(Vec<String>, Option<String>)> {
        let result = self
            .rpc("thread/loaded/list", json!({"limit":128,"cursor":cursor}))
            .await?;
        let ids = result["data"]
            .as_array()
            .context("invalid loaded thread list")?;
        ensure!(ids.len() <= 128, "too many loaded threads in one page");
        let mut threads = Vec::new();
        for id in ids {
            let id = id.as_str().context("invalid loaded thread ID")?;
            let uuid = uuid::Uuid::parse_str(id)?;
            ensure!(
                !uuid.is_nil() && uuid.to_string() == id && !threads.iter().any(|s| s == id),
                "invalid or duplicate loaded thread ID"
            );
            threads.push(id.to_owned());
        }
        let next = match result.get("nextCursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(next))
                if !next.is_empty() && next.len() <= 512 && Some(next.as_str()) != cursor =>
            {
                Some(next.clone())
            }
            _ => anyhow::bail!("invalid loaded thread cursor"),
        };
        Ok((threads, next))
    }

    async fn connect(path: &Path) -> Result<Self> {
        Self::connect_with_limit(path, 1024 * 1024).await
    }

    pub(crate) async fn connect_with_limit(path: &Path, limit: usize) -> Result<Self> {
        let socket = connect_socket(path, limit).await?;
        let mut host = Self {
            socket,
            sequence: 0,
        };
        host.rpc(
            "initialize",
            json!({"clientInfo":{"name":"gent-wake","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}}),
        )
        .await?;
        tokio::time::timeout(
            RPC_TIMEOUT,
            host.socket.send(Message::Text(
                json!({"method":"initialized"}).to_string().into(),
            )),
        )
        .await??;
        Ok(host)
    }

    pub(crate) async fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        self.rpc_with_timeout(method, params, RPC_TIMEOUT).await
    }

    pub(crate) async fn rpc_with_timeout(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        self.sequence += 1;
        let id = self.sequence;
        tokio::time::timeout(timeout, async {
            self.socket
                .send(Message::Text(
                    json!({"id":id,"method":method,"params":params})
                        .to_string()
                        .into(),
                ))
                .await?;
            for _ in 0..1024 {
                let frame = self.socket.next().await.context("Codex socket closed")??;
                let text = match frame {
                    Message::Text(text) => text,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    _ => anyhow::bail!("unexpected Codex socket frame"),
                };
                let value: Value = serde_json::from_str(&text)?;
                ensure!(
                    value.get("method").is_none() || value.get("id").is_none(),
                    "Gent cannot handle Codex server requests"
                );
                if value.get("id") == Some(&json!(id)) {
                    if let Some(error) = value.get("error") {
                        // Standard JSON-RPC dispatch/parameter errors precede execution.
                        if matches!(error["code"].as_i64(), Some(-32602..=-32600)) {
                            return Err(fresh::InvalidRequest.into());
                        }
                        anyhow::bail!("Codex refused operation");
                    }
                    return value
                        .get("result")
                        .cloned()
                        .context("missing Codex response");
                }
            }
            anyhow::bail!("too many Codex notifications")
        })
        .await
        .with_context(|| {
            format!(
                "Codex {method} timed out after {} seconds",
                timeout.as_secs()
            )
        })?
    }

    async fn thread_metadata(&mut self, thread: &str) -> Result<Value> {
        let mut value = self
            .rpc(
                "thread/read",
                json!({"threadId":thread,"includeTurns":false}),
            )
            .await?;
        ensure!(
            value["thread"]["id"] == thread,
            "Codex returned another thread"
        );
        Ok(value["thread"].take())
    }

    async fn input_ready(&mut self, thread: &str) -> Result<Option<InputReady>> {
        let metadata = self.thread_metadata(thread).await?;
        if metadata["canAcceptDirectInput"] != true {
            return Ok(None);
        }
        let status = &metadata["status"];
        match status["type"].as_str() {
            Some("idle" | "active") => return Ok(Some(InputReady::Normal)),
            Some("systemError")
                if status
                    .get("activeFlags")
                    .is_none_or(|flags| flags.as_array().is_some_and(Vec::is_empty)) => {}
            _ => return Ok(None),
        }
        let page = self
            .rpc(
                "thread/turns/list",
                json!({"threadId":thread,
            "sortDirection":"desc","limit":1,"itemsView":"notLoaded"}),
            )
            .await?;
        let Some([head]) = page["data"].as_array().map(Vec::as_slice) else {
            return Ok(None);
        };
        let Some(reason) = babysit::terminal_failure(head) else {
            return Ok(None);
        };
        let Some(id) = head["id"]
            .as_str()
            .filter(|id| crate::integration::wake::valid_thread(id))
        else {
            return Ok(None);
        };
        let Some((started, completed)) =
            head["startedAt"].as_i64().zip(head["completedAt"].as_i64())
        else {
            return Ok(None);
        };
        if !(0..=completed).contains(&started) || completed > gent_daemon::store::now() {
            return Ok(None);
        }
        let queue = self
            .rpc("thread/queue/list", json!({"threadId":thread}))
            .await?;
        Ok(
            (queue["data"].as_array().is_some_and(Vec::is_empty) && queue["nextCursor"].is_null())
                .then_some(InputReady::ProviderFailure {
                    turn: uuid::Uuid::parse_str(id)?,
                    completed,
                    reason,
                }),
        )
    }

    async fn standalone_thread(&mut self, thread: &str) -> Result<bool> {
        let metadata = self.thread_metadata(thread).await?;
        Ok(Self::standalone_candidate(&metadata))
    }

    fn standalone_candidate(metadata: &Value) -> bool {
        metadata["status"]["type"] == "notLoaded"
            && metadata["source"] == "cli"
            && metadata["ephemeral"] == false
    }

    async fn ready_for(&mut self, thread: &str, route: Route<'_>) -> Result<Option<InputReady>> {
        match route {
            Route::Direct(_) => self.input_ready(thread).await,
            Route::Standalone(_) => Ok(self
                .standalone_thread(thread)
                .await?
                .then_some(InputReady::StandaloneQueue)),
        }
    }

    async fn enqueue(&mut self, thread: &str, attempt: &str, prompt: &str) -> Result<String> {
        let result = self.rpc("thread/queue/add", json!({
            "threadId":thread, "clientUserMessageId":attempt, "input":[{"type":"text","text":prompt}]
        })).await?;
        let queued = &result["queuedSubmission"];
        ensure!(
            queued["clientUserMessageId"] == attempt
                && matches!(queued["input"].as_array().map(Vec::as_slice),
                Some([item]) if item["type"] == "text" && item["text"] == prompt),
            "Codex returned another queued input"
        );
        Self::submission_id(&queued["id"])
    }

    async fn submit(&mut self, thread: &str, attempt: &str, prompt: &str) -> Result<String> {
        // Ordinary native input starts an idle turn or appends to an active
        // one. Do not park it in the next-turn queue, interrupt work, or change
        // the host's model, permission, or execution settings.
        let result = self
            .rpc(
                "turn/start",
                json!({"threadId":thread,"clientUserMessageId":attempt,
            "input":[{"type":"text","text":prompt}]}),
            )
            .await?;
        Self::submission_id(&result["turn"]["id"])
    }

    fn submission_id(value: &Value) -> Result<String> {
        let id = value.as_str().context("missing host submission ID")?;
        ensure!(
            crate::integration::wake::valid_thread(id),
            "invalid host submission ID"
        );
        Ok(id.into())
    }
}

#[cfg(test)]
mod tests;
