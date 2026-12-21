//! Report the CLI, installed binary and authenticated daemon independently.
use super::{
    ReleaseRef, build_info, config,
    install::{self, Installation},
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

// Status must remain readable during a channel lookup failure, particularly
// when an operator is diagnosing an older daemon's pending activation.
pub(super) fn with_channel(home: &Path, mut report: Value) -> Value {
    match ReleaseRef::current(home) {
        Ok(channel) => {
            report["channel"] = json!(channel.channel);
            report["release_ref"] = json!(channel.reference);
        }
        Err(error) => {
            report["channel"] = Value::Null;
            report["release_ref"] = Value::Null;
            report["channel_error"] = json!(error.to_string());
        }
    }
    report
}

pub(super) async fn report(home: &Path, installation: &Installation) -> Result<Value> {
    let probe = tokio::time::timeout(
        Duration::from_secs(2),
        crate::owner(home, gent_protocol::OwnerOp::Status),
    )
    .await;
    let (running, daemon) = match probe {
        Ok(Ok(status)) => (
            status.get("build").cloned().unwrap_or(Value::Null),
            json!({"reachable":true,"process_id":status["process_id"],"error":null}),
        ),
        Ok(Err(error)) => (
            Value::Null,
            json!({"reachable":false,"error":error.to_string()}),
        ),
        Err(_) => (
            Value::Null,
            json!({"reachable":false,"error":"daemon status timed out"}),
        ),
    };
    let pending = installation.pending()?;
    let applied = installation.applied_channel(home);
    let resolution = installation.read::<super::release::Resolution>("last-resolution.json");
    let cleanup = installation.read::<Value>("cache-cleanup.json");
    let settings = config::load(home)?;
    Ok(with_channel(
        home,
        json!({
            "applied_channel":applied.as_ref().ok(),
            "applied_channel_error":applied.as_ref().err().map(|_| "cannot read the applied release channel"),
            "enabled":settings.updates()?.enabled,
            "cache_max_bytes":settings.update_cache_bytes()?,
            "last_cache_cleanup":cleanup.unwrap_or_else(|_| Some(json!({"error":"cannot read the last cache cleanup"}))),
            "check_interval_seconds":300,
            "cli":build_info::current(),
            "running":running,
            "daemon":daemon,
            "installed":install::inspect(&installation.binary).await?,
            "update_in_progress":installation.try_lock()?.is_none(),
            "update":installation.status()?,
            "last_resolution":resolution.as_ref().ok().and_then(Option::as_ref),
            "resolution_error":resolution.err().map(|_| "cannot read the last Git resolution"),
            "activation_pending":pending.is_some(),
            "activation_home":pending.as_ref().map(|p| &p.home),
            "activation_starting":pending.as_ref().map(|p| p.starting),
            "build_log":installation.directory.join("build.log"),
            "integrations":crate::integration::refresh::status(home).unwrap_or_else(|e| json!({"state":"needs_attention","error":e.to_string()})),
        }),
    ))
}

// Poll only bounded local metadata. An interrupted build can leave a phase
// behind, so require a live writer before displaying build progress.
pub(super) fn progress(installation: &Installation, now: u64) -> Result<Option<String>> {
    if let Some(pending) = installation.pending()? {
        return Ok(Some(
            if pending.starting {
                "Update · Starting daemon"
            } else {
                "Update · Waiting for activation"
            }
            .into(),
        ));
    }
    let status = installation.status()?;
    let phase = match status.phase.as_str() {
        "building" => "Building",
        "verifying" => "Verifying",
        "installing" => "Installing",
        _ => return Ok(None),
    };
    if installation.try_lock()?.is_some() {
        return Ok(None);
    }
    let mut label = format!("Update · {phase}");
    if let Some(rev) = status
        .blessed_commit
        .filter(|rev| build_info::valid_commit(rev))
    {
        label.push_str(&format!(" {}", &rev[..7]));
    }
    if let Some(started) = status.last_checked.filter(|at| *at <= now) {
        let elapsed = now - started;
        label.push_str(&format!(" · {}:{:02}", elapsed / 60, elapsed % 60));
    }
    Ok(Some(label))
}
