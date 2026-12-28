//! Codex can retain the previous stdio pipes after replacing a connector.
//! A contender can request a check, never revoke an owner. Only the owner
//! can yield, after the private Codex endpoint independently identifies the
//! waiting process as the selected connection for this exact thread.
use super::*;
use crate::{
    managed_file::{Snapshot, lock_for},
    mcp::binding,
    wake::codex::Host as Server,
};
use std::{
    collections::BTreeSet,
    io::Write,
    sync::{Arc, Mutex},
};
use tokio::sync::Notify;
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(super) struct Connection {
    instance: Uuid,
    signal: PathBuf,
    retired: BTreeSet<String>,
    stop: Arc<Notify>,
}

// This file is a short-lived rendezvous, never a replacement binding. The
// host-wide bindings.lock serializes the waiters. Keep all lock inodes stable.
pub(super) struct Waiting(File);
impl Drop for Waiting {
    fn drop(&mut self) {
        let _ = self.0.set_len(0);
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    thread: String,
    instance: Uuid,
}

pub(super) fn busy(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
}

impl Connection {
    fn new(folder: &Path, endpoint: &Path) -> Self {
        let scope = digest(&json!(endpoint));
        Self {
            instance: Uuid::new_v4(),
            signal: folder.join(format!("codex-handoff-{scope}.lock")),
            retired: BTreeSet::new(),
            stop: Arc::new(Notify::new()),
        }
    }

    pub(super) fn request(&self, path: &Path, meta: &Value) -> Result<Option<Waiting>> {
        let Some(thread) = meta["threadId"].as_str().filter(|t| wake::valid_thread(t)) else {
            return Ok(None);
        };
        // Normal acquisitions never publish a request. Keep the original
        // bounded wait and both exclusive locks, including for legacy owners.
        match lock_for(&binding::sidecar(path, ".binding.lock"), Duration::ZERO) {
            Ok(_) => return Ok(None),
            Err(error) if busy(&error) => (),
            Err(error) => return Err(error),
        }
        let mut waiting = Waiting(lock_for(&self.signal, Duration::ZERO)?);
        waiting.0.set_len(0)?;
        waiting.0.write_all(&serde_json::to_vec(&Candidate {
            thread: thread.into(),
            instance: self.instance,
        })?)?;
        Ok(Some(waiting))
    }
}

impl Bindings {
    pub(super) fn check_new_binding(&self, meta: &Value) -> Result<()> {
        let mut count = self.active.len();
        if let Some(connection) = &self.connection {
            // A drained connection has stopped its wake watcher. It must
            // never reopen, even if the old pipes receive a new thread.
            ensure!(
                connection.retired.is_empty()
                    || (!self.active.is_empty()
                        && !connection
                            .retired
                            .contains(meta["threadId"].as_str().unwrap_or_default())),
                "Codex replaced this Gent connection. Use the current connector in the original thread."
            );
            count += connection.retired.len();
        }
        ensure!(
            count < MAX_BINDINGS,
            "MCP connection binding limit reached; reconnect the host"
        );
        Ok(())
    }

    pub(crate) fn connection_id(&self) -> Option<Uuid> {
        self.connection.as_ref().map(|c| c.instance)
    }

    pub(crate) fn retirement(&self) -> Option<Arc<Notify>> {
        self.connection.as_ref().map(|c| c.stop.clone())
    }

    pub(crate) fn codex_call_guard(&self, meta: &Value) -> Option<Arc<binding::Opened>> {
        self.connection.as_ref()?;
        let key = session_key(meta["threadId"].as_str()?, None);
        self.active.get(&key).map(|b| b.opened.clone())
    }
}

pub(crate) struct Monitor(tokio::task::JoinHandle<()>);
impl Drop for Monitor {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) fn watch(home: &Path, socket: &Path, bindings: Arc<Mutex<Bindings>>) -> Result<Monitor> {
    let registry = wake::Registry::codex(home, socket)?;
    let signal = {
        let mut state = bindings.lock().expect("host bindings lock poisoned");
        let connection = Connection::new(&state.folder, &registry.endpoint);
        let signal = connection.signal.clone();
        state.connection = Some(connection);
        signal
    };
    Ok(Monitor(tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if !fs::symlink_metadata(&signal).is_ok_and(|m| m.len() > 0) {
                continue;
            }
            // Socket failure, stale status, incomplete writes and timeouts
            // all leave the incumbent owner in place.
            if matches!(
                tokio::time::timeout(
                    Duration::from_secs(2),
                    consider(&bindings, &registry, &signal)
                )
                .await,
                Ok(Ok(true))
            ) {
                return;
            }
        }
    })))
}

fn still_waiting(request: &Snapshot) -> Result<()> {
    request.verify()?;
    ensure!(
        lock_for(&request.path, Duration::ZERO).is_err_and(|e| busy(&e)),
        "handoff request expired"
    );
    Ok(())
}

async fn consider(
    bindings: &Mutex<Bindings>,
    registry: &wake::Registry,
    signal: &Path,
) -> Result<bool> {
    let saved = wake::snapshot(signal)?;
    let candidate: Candidate =
        serde_json::from_str(saved.text.as_deref().context("missing request")?)?;
    let thread = &candidate.thread;
    ensure!(
        wake::valid_thread(thread) && !candidate.instance.is_nil(),
        "invalid request"
    );
    let key = session_key(thread, None);
    let credential = {
        let Ok(state) = bindings.try_lock() else {
            return Ok(false);
        };
        let Some(binding) = state.active.get(&key) else {
            return Ok(false);
        };
        if binding.codex_thread.as_ref() != Some(thread)
            || state.connection_id() == Some(candidate.instance)
            || Arc::strong_count(&binding.opened) != 1
        {
            return Ok(false);
        }
        binding.credential.clone()
    };
    still_waiting(&saved)?;
    let mut server = Server::connect_with_limit(&registry.endpoint, 2 * 1024 * 1024).await?;
    ensure!(
        server.has_loaded_thread(thread).await?,
        "thread unavailable"
    );
    let status = catalogue::status(&mut server, thread).await?;
    let meta = catalogue::tools_meta(&status)?;
    ensure!(
        meta["gent.link/connection"] == json!(candidate.instance)
            && meta["gent.link/catalogue"]
                .as_str()
                .is_some_and(|id| id.len() == 24 && id.bytes().all(|b| b.is_ascii_hexdigit())),
        "different connector selected"
    );
    ensure!(
        registry.credential(thread)?.as_ref() == Some(&credential),
        "binding changed"
    );
    let Ok(mut state) = bindings.try_lock() else {
        return Ok(false);
    };
    still_waiting(&saved)?;
    let Some(binding) = state.active.get(&key) else {
        return Ok(false);
    };
    if binding.credential != credential || Arc::strong_count(&binding.opened) != 1 {
        return Ok(false);
    }
    state.active.remove(&key);
    let drained = state.active.is_empty();
    let connection = state.connection.as_mut().context("missing connection")?;
    connection.retired.insert(thread.clone());
    if drained {
        connection.stop.notify_one();
    }
    Ok(drained)
}
