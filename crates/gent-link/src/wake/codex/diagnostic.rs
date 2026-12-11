//! A native MCP identity call can inspect its own thread without starting a turn.
use super::Host;
use serde::Serialize;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::sync::Semaphore;

const TIMEOUT: Duration = Duration::from_millis(750);
static PROBES: Semaphore = Semaphore::const_new(4);

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Ready,
    EligibleUnverified,
    SocketNotConfigured,
    SocketUnavailable,
    ThreadIdUnavailable,
    ThreadNotLoaded,
    DirectInputUnavailable,
    ThreadUnverified,
    ProbeBusy,
    ProbeTimedOut,
}

pub(crate) async fn diagnose_thread(home: &Path, socket: Option<&Path>, thread: &str) -> Value {
    let home = home.to_owned();
    diagnose(socket, thread, move |socket| {
        super::standalone::managed_terminal(&home, socket)
    })
    .await
}

pub(super) async fn diagnose(
    socket: Option<&Path>,
    thread: &str,
    managed_terminal: impl FnOnce(&Path) -> bool + Send + 'static,
) -> Value {
    let valid_id = crate::integration::wake::valid_thread(thread);
    let state = match socket {
        None => State::SocketNotConfigured,
        Some(_) if !valid_id => State::ThreadIdUnavailable,
        Some(socket) => probe(socket, thread, managed_terminal).await,
    };
    let mut report = json!({"scope":"this_codex_thread", "state":state});
    if valid_id {
        report["thread_id"] = json!(thread);
    }
    let next = match state {
        State::Ready => {
            report["route"] = json!("direct_input");
            return report;
        }
        State::EligibleUnverified => {
            report["route"] = json!("standalone_queue");
            report["guidance"] = json!("Leave this Codex CLI chat open. With incoming work, Gent can prepare the managed socket and try the native queue for this same thread. See inbox_delivery for evidence of submission and intake.");
            return report;
        }
        State::SocketNotConfigured =>
            "If you want automatic delivery, configure the socket for this chat's Gent MCP connection. For a managed CLI profile, use `gent integration install codex` in the original CODEX_HOME, then reconnect Gent in this chat.".to_owned(),
        State::SocketUnavailable =>
            "Check `gent integration status codex --live` for the original Codex profile. For a custom socket, check that the configured server is reachable and owns this thread.".to_owned(),
        State::ThreadNotLoaded | State::ThreadUnverified =>
            format!("Check which Codex host owns this thread. If you choose to move it, finish active work and release it on that host first. For the default CLI socket, resume the same chat with `codex resume --remote unix:// {thread}` in the original CODEX_HOME. For a custom socket or editor, reopen this thread through its configured host."),
        State::DirectInputUnavailable =>
            "Check the owning Codex host for a direct-input restriction on this chat.".to_owned(),
        State::ThreadIdUnavailable =>
            "Reconnect Gent in the original Codex conversation to check its native thread ID.".to_owned(),
        State::ProbeBusy | State::ProbeTimedOut => {
            report["guidance"] = json!("Leave this chat open. The readiness check could not finish within its limits. Call gent_identity here later to check again.");
            return report;
        }
    };
    report["guidance"] = json!(format!(
        "{next} Use gent_inbox for pending messages and retry gent_identity in this chat."
    ));
    report
}

async fn probe(
    socket: &Path,
    thread: &str,
    managed_terminal: impl FnOnce(&Path) -> bool + Send + 'static,
) -> State {
    let Ok(slot) = PROBES.try_acquire() else {
        return State::ProbeBusy;
    };
    let check = async {
        let fallback = match Host::connect_with_limit(socket, 256 * 1024).await {
            Err(error) if crate::integration::runtime::endpoint_absent(&error) => {
                State::SocketUnavailable
            }
            Err(_) => return State::SocketUnavailable,
            Ok(mut host) => {
                let Ok(metadata) = host.thread_metadata(thread).await else {
                    return State::ThreadUnverified;
                };
                match metadata["status"]["type"].as_str() {
                    Some("notLoaded") if Host::standalone_candidate(&metadata) => {
                        State::ThreadNotLoaded
                    }
                    Some("notLoaded") => return State::ThreadNotLoaded,
                    Some("idle" | "active") if metadata["canAcceptDirectInput"] == true => {
                        return State::Ready;
                    }
                    Some("idle" | "active") if metadata["canAcceptDirectInput"] == false => {
                        return State::DirectInputUnavailable;
                    }
                    // The systemError exception in dispatch needs additional host evidence.
                    // Keep this check metadata-only on that and future host states.
                    _ => return State::ThreadUnverified,
                }
            }
        };
        let socket = socket.to_owned();
        // Retain the slot through the OS parent and installation checks even
        // if the caller's deadline expires while the blocking task is running.
        let eligible = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            managed_terminal(&socket)
        })
        .await
        .unwrap_or(false);
        if eligible {
            State::EligibleUnverified
        } else {
            fallback
        }
    };
    tokio::time::timeout(TIMEOUT, check)
        .await
        .unwrap_or(State::ProbeTimedOut)
}
