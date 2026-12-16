//! The bridge carries credentials in paths, headers and bodies. Only fixed
//! categories and HTTP statuses may cross this diagnostic boundary.
use std::{
    collections::BTreeMap,
    io::Write,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::Error as SocketError;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Stage {
    Credential,
    Connect,
    Socket,
    Admission,
    Grant,
    Management,
    Dispatch,
    Response,
    Checkpoint,
    Send,
    Task,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Cause {
    Busy,
    Draining,
    Timeout,
    Disconnected,
    Protocol,
    Socket,
    Handshake(u16),
    GrantLost,
    GrantExpired,
    CarrierChanged,
    UploadPending,
    CheckpointFull,
    CheckpointRejected(u16),
    Storage,
    InvalidBody,
    ResponseBody,
    Http,
    RpcInternalError,
    Interrupted,
    Failed,
}

impl Cause {
    pub(super) fn classify(error: &anyhow::Error) -> Self {
        if error.is::<gent_daemon::hosted::PendingFileUpload>() {
            return Self::UploadPending;
        }
        if error.is::<tokio::time::error::Elapsed>() {
            return Self::Timeout;
        }
        if let Some(socket) = error.downcast_ref::<SocketError>() {
            return match socket {
                SocketError::Http(response) => Self::Handshake(response.status().as_u16()),
                _ => Self::Socket,
            };
        }
        if error.is::<rusqlite::Error>() {
            return Self::Storage;
        }
        if error.is::<base64::DecodeError>() {
            return Self::InvalidBody;
        }
        if error.is::<axum::Error>() {
            return Self::ResponseBody;
        }
        // Several daemon and checkpoint errors are untyped. Match the exact
        // known forms, never format an arbitrary error or its source chain.
        let message = error
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| error.downcast_ref::<String>().map(String::as_str))
            .unwrap_or_default();
        match message {
            "web checkpoint capacity reached" => Self::CheckpointFull,
            "web carrier grant lost" => Self::GrantLost,
            "web work grant expired" | "web carrier grant expired" | "local web grant expired" => {
                Self::GrantExpired
            }
            "web carrier grant changed"
            | "web carrier lease changed"
            | "web carrier epoch changed"
            | "web checkpoint lease or revision changed"
            | "web carrier changed" => Self::CarrierChanged,
            "hosted MCP heartbeat timed out" => Self::Timeout,
            "hosted MCP connection ended" | "hosted MCP handshake ended" => Self::Disconnected,
            "invalid hosted request"
            | "invalid hosted response"
            | "invalid hosted frame"
            | "repeated hosted request ID"
            | "unsupported hosted MCP protocol"
            | "bridge did not confirm passive web carrier" => Self::Protocol,
            _ => {
                let status = message
                    .strip_prefix("web checkpoint operation rejected (")
                    .and_then(|s| s.strip_suffix("); retry the original operation"))
                    .or_else(|| {
                        message
                            .strip_prefix("web checkpoint staging failed (")?
                            .strip_suffix(')')
                    });
                match status.filter(|s| s.len() == 3).and_then(|s| s.parse().ok()) {
                    Some(code @ 400..=599) => Self::CheckpointRejected(code),
                    _ => Self::Failed,
                }
            }
        }
    }
}

// Share the limit across nodes and reconnects. Routine discovery 4xx replies
// cannot consume the slot for a server failure. No request-derived keys.
#[derive(Default)]
struct Recent(BTreeMap<(Stage, bool), Instant>);

impl Recent {
    fn admit(&mut self, stage: Stage, status: Option<u16>, now: Instant) -> bool {
        let key = (stage, matches!(status, Some(400..=499)));
        if self
            .0
            .get(&key)
            .is_some_and(|last| now.duration_since(*last) < Duration::from_secs(30))
        {
            return false;
        }
        self.0.insert(key, now);
        true
    }
}

pub(super) fn report(stage: Stage, cause: Cause, status: Option<u16>, local_status: Option<u16>) {
    static RECENT: Mutex<Recent> = Mutex::new(Recent(BTreeMap::new()));
    if RECENT
        .lock()
        .is_ok_and(|mut recent| recent.admit(stage, status, Instant::now()))
    {
        let mut line = format!("Gent hosted MCP failure stage={stage:?} cause={cause:?}");
        if let Some(status) = status {
            line.push_str(&format!(" status={status}"));
        }
        if let Some(local) = local_status {
            line.push_str(&format!(" local_status={local}"));
        }
        if cause == Cause::RpcInternalError {
            line.push_str(" rpc_code=-32603");
        }
        if matches!(stage, Stage::Credential | Stage::Connect | Stage::Socket) {
            line.push_str(". Accepted tool calls are not replayed.");
        }
        // A request may be dropped during unwinding or with stderr closed.
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_recognized_failures_and_statuses_survive_classification() {
        let status = 409;
        let rejected = anyhow::anyhow!(
            "web checkpoint operation rejected ({status}); retry the original operation"
        );
        assert_eq!(Cause::classify(&rejected), Cause::CheckpointRejected(409));
        assert_eq!(
            Cause::classify(&anyhow::anyhow!("web checkpoint staging failed (503)")),
            Cause::CheckpointRejected(503)
        );
        assert_eq!(
            Cause::classify(&anyhow::anyhow!("web carrier grant lost")),
            Cause::GrantLost
        );
        for message in [
            "web checkpoint staging failed (999)",
            "web checkpoint staging failed (503)\nBearer fixture-secret",
            "web file upload is pending; checkpoint will retry /private/fixture",
            "https://fixture.invalid/mcp/secret?chat=private",
        ] {
            assert_eq!(
                Cause::classify(&anyhow::Error::msg(message.to_owned())),
                Cause::Failed
            );
        }
    }

    #[test]
    fn failures_are_limited_by_stage_across_all_statuses_and_reconnects() {
        let mut recent = Recent::default();
        let now = Instant::now();
        assert!(recent.admit(Stage::Dispatch, Some(404), now));
        assert!(recent.admit(Stage::Dispatch, Some(500), now));
        for code in 400..600 {
            assert!(!recent.admit(Stage::Dispatch, Some(code), now + Duration::from_secs(29)));
        }
        assert_eq!(recent.0.len(), 2);
        assert!(recent.admit(Stage::Checkpoint, Some(502), now));
        assert!(recent.admit(Stage::Dispatch, Some(503), now + Duration::from_secs(30)));
    }
}
