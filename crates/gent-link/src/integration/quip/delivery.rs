//! Submit one external mail per scheduler visit. Quip durably deduplicates the
//! original Gent message ID within the bound session, including held mail.
use super::{Profile, enabled};
use crate::integration::{Host, executable, wake::valid_thread};
use anyhow::{Context, Result, anyhow, ensure};
use gent_protocol::{
    AgentOp, RelayMessageKind, Request,
    wake::{PromptFormat, WakeDelivery, WakeRecord, WakeState, WakeTarget},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs,
    io::{Seek, Write},
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{io::AsyncReadExt, net::UnixStream, process::Command, time::timeout};

mod support;

const HOST_TIMEOUT: Duration = Duration::from_secs(5);
const RECEIPT_LIMIT: u64 = 4096;

async fn rpc(home: &Path, credential: &str, action: AgentOp) -> Result<Value> {
    gent_daemon::request(
        home,
        Request::Agent {
            credential: credential.into(),
            action,
        },
    )
    .await
}

// Do not consume a fresh claim when the selected Quip daemon is already down.
// The deliver CLI authenticates its own connection again.
async fn check_socket(profile: &Profile) -> Result<()> {
    let path = profile.state.join("daemon.sock");
    let meta = fs::symlink_metadata(&path).context("Quip daemon unavailable")?;
    let uid = rustix::process::geteuid().as_raw();
    ensure!(
        meta.file_type().is_socket() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "invalid Quip daemon socket"
    );
    let stream = timeout(HOST_TIMEOUT, UnixStream::connect(path))
        .await
        .context("Quip daemon connection timed out")?
        .context("Quip daemon unavailable")?;
    ensure!(stream.peer_cred()?.uid() == uid, "invalid Quip daemon peer");
    Ok(())
}

pub(super) async fn dispatch(
    home: &Path,
    profile: &Profile,
    session: &str,
    credential: &str,
) -> Result<()> {
    ensure!(valid_thread(session), "invalid Quip session ID");
    if !enabled(home, profile)? {
        return Ok(());
    }
    let target = WakeTarget::Quip {
        session_id: session.into(),
    };
    let pending = rpc(home, credential, AgentOp::WakePending).await?;
    let recipient = pending["agent"]
        .as_str()
        .filter(|s| valid_thread(s))
        .context("invalid Gent recipient")?;
    let fresh = pending["pending"]
        .as_array()
        .context("invalid Gent wake page")?;
    let claimed = rpc(
        home,
        credential,
        AgentOp::WakeDirectPending {
            target: target.clone(),
        },
    )
    .await?;
    let claims = claimed["pending"]
        .as_array()
        .context("invalid Gent direct wake page")?;
    if fresh.is_empty()
        && !claims
            .iter()
            .any(|item| item["record"]["state"] == "uncertain")
    {
        return Ok(());
    }
    let binary = executable::resolve(Host::Quip)?;
    ensure!(binary.is_absolute(), "Quip executable must be absolute");
    check_socket(profile).await?;
    for item in claims {
        let record: WakeRecord = serde_json::from_value(item["record"].clone())?;
        ensure!(
            record.agent == recipient && record.target == target,
            "Quip claim scope changed"
        );
        if record.state == WakeState::Uncertain
            && record.inbox_seen_at.is_none()
            && submit(home, profile, credential, &binary, &record).await?
        {
            return Ok(());
        }
    }
    let Some(item) = fresh.first() else {
        return Ok(());
    };
    let message = item["message_id"]
        .as_str()
        .filter(|s| valid_thread(s))
        .context("invalid pending message ID")?;
    let attempt = uuid::Uuid::new_v4().to_string();
    let claim = PromptFormat::negotiate(&pending).for_message(item).claim(
        message,
        &attempt,
        target.clone(),
    );
    if !enabled(home, profile)? {
        return Ok(());
    }
    let granted = rpc(home, credential, claim).await?;
    if granted["may_submit"] == true {
        let record: WakeRecord = serde_json::from_value(granted["record"].clone())?;
        ensure!(
            record.agent == recipient
                && record.target == target
                && record.message_id == message
                && record.attempt_id == attempt,
            "Quip claim scope changed"
        );
        submit(home, profile, credential, &binary, &record).await?;
    }
    Ok(())
}

// False means this claim ceased to be eligible. Other mail may still be due.
async fn submit(
    home: &Path,
    profile: &Profile,
    credential: &str,
    binary: &Path,
    record: &WakeRecord,
) -> Result<bool> {
    let WakeTarget::Quip { session_id } = &record.target else {
        anyhow::bail!("invalid Quip target")
    };
    ensure!(
        valid_thread(&record.message_id) && valid_thread(&record.attempt_id),
        "invalid direct wake identifiers"
    );
    let read = || {
        rpc(
            home,
            credential,
            AgentOp::WakeDirectRead {
                message_id: record.message_id.clone(),
                attempt_id: record.attempt_id.clone(),
                target: record.target.clone(),
            },
        )
    };
    let mut checked = read().await?;
    let mut scheduled_wake = false;
    if checked["eligible"] == true && checked["scheduled_wake"] == true {
        let supported = support::scheduled_wake(binary).await;
        // A probe can overlap cancellation, intake, a policy change or a
        // daemon upgrade. Use the final direct read for both bytes and hint.
        checked = read().await?;
        scheduled_wake = supported && checked["scheduled_wake"] == true;
    }
    if checked["eligible"] != true {
        return Ok(false);
    }
    let current: WakeRecord = serde_json::from_value(checked["record"].clone())?;
    ensure!(
        current == *record
            && current.state == WakeState::Uncertain
            && current.submission_id.is_none()
            && current.inbox_seen_at.is_none(),
        "Quip claim changed"
    );
    let delivery: WakeDelivery = serde_json::from_value(checked["delivery"].clone())?;
    ensure!(
        delivery.message.id == record.message_id
            && delivery.message.recipient == record.agent
            && delivery.sender.id == delivery.message.sender
            && !delivery.sender.revoked
            && !delivery.message.acknowledged,
        "Quip message scope changed"
    );
    let prompt = crate::wake::claimed_prompt(&delivery, &checked)?;
    if !deliver(
        home,
        profile,
        binary,
        session_id,
        &delivery,
        &prompt,
        scheduled_wake,
    )
    .await?
    {
        return Ok(false);
    }
    rpc(
        home,
        credential,
        AgentOp::WakeSubmitted {
            message_id: record.message_id.clone(),
            attempt_id: record.attempt_id.clone(),
            submission_id: record.message_id.clone(),
        },
    )
    .await?;
    Ok(true)
}

async fn deliver(
    home: &Path,
    profile: &Profile,
    binary: &Path,
    session_id: &str,
    delivery: &WakeDelivery,
    prompt: &str,
    scheduled_wake: bool,
) -> Result<bool> {
    let expects_reply =
        delivery.message.relay.as_ref().is_some_and(|r| {
            matches!(r.kind, RelayMessageKind::Request | RelayMessageKind::Cancel)
        });
    let from = origin_label(delivery, prompt);
    // Supply a complete, anonymous stdin before spawning. Even a crash in Gent
    // cannot give Quip a truncated body under the permanent deduplication ID.
    let mut input = tempfile::tempfile_in(home)?;
    input.write_all(prompt.as_bytes())?;
    input.rewind()?;
    let mut command = Command::new(binary);
    command
        .env_clear()
        .current_dir("/")
        .arg("--state-dir")
        .arg(&profile.state)
        .arg("--config-dir")
        .arg(&profile.config)
        .arg("deliver")
        .arg("--session")
        .arg(session_id);
    if from.starts_with('-') {
        command.arg(format!("--from={from}"));
    } else {
        command.arg("--from").arg(from);
    }
    command.arg("--message-id").arg(&delivery.message.id);
    if expects_reply {
        command.arg("--expects-reply");
    } else if scheduled_wake
        && delivery.message.relay.is_none()
        && delivery.message.reply_to.is_none()
        && prompt != delivery.quip_inbox_prompt()
    {
        command.arg("--scheduled-wake");
    }
    command.stdin(input);
    if !enabled(home, profile)? {
        return Ok(false);
    }
    let expires = Duration::from_secs(delivery.message.expires_at.try_into()?);
    let remaining = expires.saturating_sub(SystemTime::now().duration_since(UNIX_EPOCH)?);
    if remaining.is_zero() {
        return Ok(false);
    }
    receipt(
        command,
        session_id,
        &delivery.message.id,
        remaining.min(HOST_TIMEOUT),
    )
    .await?;
    Ok(true)
}

fn origin_label<'a>(delivery: &'a WakeDelivery, prompt: &str) -> &'a str {
    use icu_properties::{CodePointMapData, props::GeneralCategory};
    let label = &delivery.sender.name;
    let allowed = (1..=128).contains(&label.len())
        && label.trim() == label
        && !label.chars().any(|c| {
            c.is_control()
                || matches!(c, '"' | '<' | '>' | '&' | '\\' | '`')
                || CodePointMapData::<GeneralCategory>::new().get(c) == GeneralCategory::Format
        });
    // Inbox references and file check-ins have no display name in their
    // claimed bytes. Their envelope must also survive a rename on retry.
    if !allowed
        || prompt == delivery.quip_inbox_prompt()
        || (delivery.message.relay.is_none()
            && prompt == delivery.prompt_for(PromptFormat::FileCheckin))
    {
        &delivery.message.sender
    } else {
        label
    }
}

#[derive(Deserialize)]
struct Receipt {
    ok: bool,
    session_id: String,
    message_id: String,
    disposition: Disposition,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Disposition {
    StartedTurn,
    Queued,
    Held,
}

async fn receipt(
    mut command: Command,
    session: &str,
    message: &str,
    deadline: Duration,
) -> Result<()> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("cannot execute Quip delivery")?;
    let mut output = child
        .stdout
        .take()
        .context("missing Quip stdout")?
        .take(RECEIPT_LIMIT + 1);
    let read = async {
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes).await?;
        ensure!(
            bytes.len() as u64 <= RECEIPT_LIMIT,
            "oversized Quip receipt"
        );
        let receipt: Receipt =
            serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid Quip delivery receipt"))?;
        ensure!(
            receipt.ok && receipt.session_id == session && receipt.message_id == message,
            "Quip receipt identifiers changed"
        );
        Ok(receipt.disposition)
    };
    let run = async {
        let (status, _accepted) = tokio::try_join!(async { Ok(child.wait().await?) }, read)?;
        ensure!(status.success(), "Quip delivery command failed");
        Ok(())
    };
    let result = timeout(deadline, run)
        .await
        .context("Quip delivery timed out")
        .and_then(|r| r);
    if result.is_err() {
        let _ = child.kill().await;
    }
    result
}

#[cfg(test)]
mod tests;
