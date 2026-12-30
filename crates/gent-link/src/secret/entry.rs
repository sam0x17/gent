//! A host-bound request carries public metadata only. The terminal helper
//! seals to a fresh local identity or to a verified receiver's one-use key.
pub(crate) mod compat;
mod desktop;
pub(crate) mod pipes;
pub(crate) mod receiver;
use super::{PromptFallback, files, open, seal_bytes, terminal, tmux};
use crate::{integration::Host, managed_file, node_home};
use age::x25519;
use anyhow::{Context, Result, ensure};
use gent_daemon::config;
use gent_protocol::secret_handoff::{Endpoint, EntryPrompt, Ready, Step, Transfer, valid_purpose};
use gent_protocol::{
    AgentOp, OwnerOp, Request, secret_handoff::ENTRY_LIFETIME_SECONDS as LIFETIME,
};
use rmcp::model::Tool;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const RETAIN: u64 = 86_400;

#[derive(clap::Args)]
pub struct Args {
    /// Omit to choose a pending request, or open the only one directly.
    request_id: Option<String>,
    #[arg(long, requires_all = ["expect_generation", "expect_node", "request_id"])]
    expect_chat: Option<String>,
    #[arg(long, requires = "expect_chat")]
    expect_generation: Option<u64>,
    #[arg(long, requires = "expect_chat")]
    expect_node: Option<String>,
    #[cfg(target_os = "linux")]
    #[arg(long, hide = true, requires = "request_id")]
    screen_client: Option<u32>,
}

pub(crate) fn tool() -> Tool {
    serde_json::from_value(json!({
        "name":"gent_secret_request",
        "description":"Only with explicit user authorization for private entry. Supply a short public purpose and new UUIDv7 from gent_request_ids. For another native chat wait for gent_secret_prepare there, then supply its exact recipient chat ID, purpose and request_id. Never collect locally to forward. Never include a secret. For an inline Gent Desktop Inbox request use inbox_only=true with optional public message and separate HTTPS url. Otherwise in Codex show Gent Secrets and the final 12 request_id characters before the first call for tmux or GNU Screen. Repeat identical arguments for status, including after reconnect. Follow next_action. Only installed returns a private file path here. Pass by path, never display or read it into chat. Never run the entry helper yourself or ask for secrets in chat.",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["request_id","purpose"],"properties":{
            "request_id":{"type":"string","format":"uuid"},
            "recipient":{"type":"string","format":"uuid","description":"Only for a prepared direct transfer. Exact receiving chat ID."},
            "purpose":{"type":"string","minLength":1,"maxLength":48,"description":"Public label such as Stripe test API key. Use letters, digits, spaces and ._/- only."},
            "message":{"type":"string","minLength":1,"maxLength":1024,"description":"Public plain-text instructions above the private field, up to 1024 UTF-8 bytes. Put the link in url."},
            "url":{"type":"string","format":"uri","maxLength":4096,"description":"Optional public HTTPS link for the user to review. No credentials, bearer links, tokens or private values."},
            "inbox_only":{"type":"boolean","description":"Post to Gent Desktop Inbox without opening a terminal popup. Returns immediately. Manual entry remains available."}
        }}
    })).expect("secret request schema")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    recipient: Option<String>,
    request_id: String,
    purpose: String,
    message: Option<String>,
    url: Option<String>,
    #[serde(default)]
    inbox_only: bool,
}

use gent_protocol::secret_handoff::EntryState as State;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    request_id: String,
    cluster_id: String,
    node_id: String,
    node_name: String,
    chat_id: String,
    chat_name: String,
    registration_generation: u64,
    host: Host,
    purpose: String,
    expires_at: u64,
    state: State,
    // A terminal may be open while Desktop offers the same prompt. Only
    // one delivery can clear this flag and take the final claim.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    terminal_open: bool,
    message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ready: Option<Ready>,
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn issued(id: &str) -> Result<u64> {
    let parsed = Uuid::parse_str(id)
        .ok()
        .filter(|v| {
            v.to_string() == id
                && v.get_version_num() == 7
                && v.get_variant() == uuid::Variant::RFC4122
        })
        .context("use a canonical UUIDv7 from gent_request_ids")?;
    Ok(parsed
        .get_timestamp()
        .context("missing request timestamp")?
        .to_unix()
        .0)
}

fn directory(home: &Path) -> Result<PathBuf> {
    let dir = home.join("secret-requests");
    config::private_dir(&dir)?;
    Ok(dir)
}

fn transfer(
    id: &str,
    purpose: &str,
    collector: &str,
    recipient: &str,
    local_generation: u64,
    step: Step,
) -> OwnerOp {
    OwnerOp::SecretTransfer {
        transfer: Box::new(Transfer {
            request_id: id.into(),
            purpose: purpose.into(),
            collector: collector.into(),
            recipient: recipient.into(),
            local_generation,
            step,
        }),
    }
}

async fn identity(home: &Path, credential: String) -> Result<(String, Endpoint)> {
    let identity = gent_daemon::request(
        home,
        Request::Agent {
            credential,
            action: AgentOp::Identity,
        },
    )
    .await?;
    ensure!(
        identity["messaging_admission"] != "unconfirmed",
        "Gent could not confirm messaging access yet. Check again with the same request ID and arguments."
    );
    let agent = &identity["agent"];
    ensure!(
        identity["node_kind"] == "native"
            && identity["messaging_enabled"] == true
            && agent["node_id"] == identity["transport_node"],
        "native messaging must be enabled"
    );
    let string = |v: &Value| {
        v.as_str()
            .map(String::from)
            .context("missing chat metadata")
    };
    Ok((
        string(&identity["cluster_id"])?,
        Endpoint {
            node_id: string(&agent["node_id"])?,
            node_name: string(&identity["node_name"])?,
            chat_id: string(&agent["id"])?,
            chat_name: string(&agent["name"])?,
            generation: identity["registration_generation"]
                .as_u64()
                .context("missing chat generation")?,
        },
    ))
}

impl Record {
    fn choice(&self) -> terminal::Choice<'_> {
        terminal::Choice {
            chat: &self.chat_name,
            host: self.host.name(),
            purpose: &self.purpose,
            reference: &self.request_id[24..],
            destination: self.ready.as_ref().map(|ready| &ready.recipient),
        }
    }
    fn load(dir: &Path, id: &str) -> Result<Self> {
        let stamp = issued(id)?;
        // The helper replaces the record atomically. A reader of the old
        // inode can observe its link count drop during publication.
        let read = || files::read(&dir.join(id), 8192, true);
        let bytes = read()
            .or_else(|_| read())
            .context("secret request unavailable")?;
        let record: Self = serde_json::from_slice(&bytes).context("invalid secret request")?;
        ensure!(
            record.request_id == id
                && valid_purpose(&record.purpose)
                && record.expires_at == stamp + LIFETIME,
            "invalid secret request"
        );
        Ok(record)
    }
    fn save(&self, dir: &Path) -> Result<()> {
        config::write_private(&dir.join(&self.request_id), &serde_json::to_vec(self)?)
    }
    fn current(&self, now: u64) -> State {
        if matches!(self.state, State::Pending | State::Entering) && now >= self.expires_at {
            State::Expired
        } else {
            self.state
        }
    }
    fn output(&self, home: &Path) -> PathBuf {
        home.join("secrets").join(&self.request_id)
    }
    fn status(
        &self,
        home: &Path,
        created: bool,
        fallback: Option<PromptFallback>,
    ) -> Result<Value> {
        let state = self.current(now()?);
        let mut status = json!({"version":1,"created":created,"request_id":self.request_id,"chat_id":self.chat_id,
            "registration_generation":self.registration_generation,"node_id":self.node_id,
            "node_name":self.node_name,"expires_at":self.expires_at,"state":state});
        if let Some(ready) = &self.ready {
            status["recipient"] = json!(ready.recipient);
        }
        match state {
            State::Sent => {
                status["message_id"] = json!(self.message_id);
                status["next_action"] = json!(
                    "Gent accepted the encrypted transfer. The receiving chat must call gent_secret_accept with this request_id. Confirm installation and application use separately. Do not resend."
                );
            }
            State::Installed => {
                status["path"] = json!(self.output(home));
                status["message_id"] = json!(self.message_id);
                status["next_action"] = json!(
                    "Use the file by path. Never print its contents. Installation does not verify the credential."
                );
            }
            State::Pending => {
                if let Some(reason) = fallback {
                    status["fallback_reason"] = json!(reason);
                }
                status["command"] = json!(format!("gent secret enter {}", self.request_id));
                status["next_action"] = json!(
                    "Ask the user to use private entry in Gent Desktop Inbox if available, or run command in a separate trusted terminal on node_name. Never ask for the value in chat. Never run it for them. Check status with identical arguments."
                );
            }
            State::Entering => {
                status["next_action"] = json!(
                    "The user can use the open private terminal or the private field in Gent Desktop Inbox if still offered. Check status with identical arguments. Never create a second request."
                )
            }
            _ => {
                status["next_action"] =
                    json!("Stop. Do not request another secret without new user authorization.")
            }
        }
        Ok(status)
    }
}

fn records(dir: &Path, time: u64) -> Result<Vec<Record>> {
    let mut records = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str() else { continue };
        let prompt = id.strip_suffix(".prompt");
        let Ok(stamp) = issued(prompt.unwrap_or(id)) else {
            continue;
        };
        if stamp.saturating_add(RETAIN) < time {
            // Keep the original registration binding while its private file exists.
            if !dir
                .join("../secrets")
                .join(prompt.unwrap_or(id))
                .try_exists()?
            {
                fs::remove_file(entry.path())?;
            }
        } else if prompt.is_none() {
            records.push(Record::load(dir, id)?);
        }
    }
    Ok(records)
}

fn create(dir: &Path, record: Record, prompt_hash: Option<[u8; 32]>) -> Result<(Record, bool)> {
    let _lock = managed_file::lock(&dir.join("requests.lock"))?;
    ensure!(
        !dir.join("../private-operations")
            .join(&record.request_id)
            .try_exists()?,
        "request ID already used"
    );
    let time = now()?;
    // Running v1 helpers scan every UUID file with deny_unknown_fields.
    // Store only an immutable digest alongside it, under the same lock.
    let context = dir.join(format!("{}.prompt", record.request_id));
    if dir.join(&record.request_id).try_exists()? {
        let saved = if context.try_exists()? {
            Some(files::read(&context, 32, true)?)
        } else {
            None
        };
        let old = Record::load(dir, &record.request_id)?;
        ensure!(
            old.chat_id == record.chat_id
                && old.cluster_id == record.cluster_id
                && old.node_id == record.node_id
                && old.host == record.host
                && old.registration_generation == record.registration_generation
                && old.purpose == record.purpose
                && saved.as_ref().map(|bytes| bytes.as_slice())
                    == prompt_hash.as_ref().map(|bytes| bytes.as_slice())
                && old.ready == record.ready,
            "secret request unavailable or changed"
        );
        return Ok((old, false));
    }
    ensure!(
        record.expires_at > time && record.expires_at <= time + LIFETIME + 60,
        "stale request ID, use gent_request_ids"
    );
    let recent = records(dir, time)?;
    ensure!(recent.len() < 1024, "too many recent secret requests");
    ensure!(
        !recent.iter().any(|r| r.chat_id == record.chat_id
            && matches!(r.current(time), State::Pending | State::Entering)),
        "this chat already has an active secret request, use its original arguments"
    );
    // Publish the retry binding first. Never silently reuse an ID after
    // interruption between the two writes.
    if let Some(hash) = prompt_hash {
        files::publish(&context, |file| file.write_all(&hash))?;
    } else {
        ensure!(!context.try_exists()?, "secret request unavailable");
    }
    record.save(dir)?;
    Ok((record, true))
}

async fn launch(home: &Path, host: Host, id: &str) -> Result<(), PromptFallback> {
    let result = tmux::launch(home, host, id).await;
    #[cfg(target_os = "linux")]
    if matches!(
        result,
        Err(PromptFallback::NoMatchingTerminal
            | PromptFallback::ActiveCallNotVisible
            | PromptFallback::RequestReferenceNotVisible)
    ) {
        match super::screen::launch(home, host, id).await {
            Err(PromptFallback::NoMatchingTerminal) => {}
            other => return other,
        }
    }
    result
}

pub(crate) async fn request(
    home: &Path,
    host: Host,
    credential: String,
    arguments: Value,
) -> Result<Value> {
    ensure!(
        arguments.get("recipient").is_none_or(Value::is_string),
        "expected a recipient chat ID"
    );
    ensure!(
        ["message", "url"]
            .iter()
            .all(|k| arguments.get(k).is_none_or(Value::is_string)),
        "expected public instructions and link as strings"
    );
    let Input {
        recipient,
        request_id,
        purpose,
        message,
        url,
        inbox_only,
    } = serde_json::from_value(arguments)
        .map_err(|_| anyhow::anyhow!("expected request_id and purpose"))?;
    let prompt = (message.is_some() || url.is_some()).then_some(EntryPrompt { message, url });
    ensure!(
        prompt.as_ref().is_none_or(EntryPrompt::valid),
        "use short public instructions and a valid HTTPS link without credentials"
    );
    let prompt_hash = if inbox_only || prompt.is_some() {
        Some(Sha256::digest(serde_json::to_vec(&(inbox_only, &prompt))?).into())
    } else {
        None
    };
    ensure!(
        valid_purpose(&purpose),
        "use a short non-sensitive purpose with letters, digits, spaces or ._/-"
    );
    let expires_at = issued(&request_id)? + LIFETIME;
    let (cluster_id, local) = identity(home, credential).await?;
    let dir = directory(home)?;
    let ready = if let Some(recipient) = recipient {
        ensure!(
            Uuid::parse_str(&recipient).is_ok_and(|v| !v.is_nil() && v.to_string() == recipient),
            "expected a recipient chat ID"
        );
        // Status reads must survive expiry and changes in remote availability.
        // create() still checks the original host, chat, arguments and generation.
        if dir.join(&request_id).try_exists()? {
            let old = Record::load(&dir, &request_id)?
                .ready
                .context("not a direct request")?;
            ensure!(old.recipient.chat_id == recipient, "recipient changed");
            Some(old)
        } else {
            let ready: Ready = serde_json::from_value(
                crate::owner(
                    home,
                    transfer(
                        &request_id,
                        &purpose,
                        &local.chat_id,
                        &recipient,
                        local.generation,
                        Step::Inspect,
                    ),
                )
                .await?,
            )?;
            ensure!(
                ready.collector == local
                    && ready.recipient.chat_id == recipient
                    && ready.cluster_id == cluster_id,
                "secret transfer changed"
            );
            super::parse_recipient(&ready.public_key)?;
            Some(ready)
        }
    } else {
        None
    };
    let (record, new) = create(
        &dir,
        Record {
            ready,
            cluster_id,
            node_id: local.node_id,
            node_name: local.node_name,
            chat_id: local.chat_id,
            chat_name: local.chat_name,
            registration_generation: local.generation,
            request_id,
            purpose,
            host,
            expires_at,
            state: State::Pending,
            terminal_open: false,
            message_id: None,
        },
        prompt_hash,
    )?;
    // Desktop is an additional route. An older daemon or a node that
    // cannot participate in Inbox must still support private terminal entry.
    let available = desktop::available(&record, now()?);
    let published = available
        && desktop::watch(home, &dir, &record, new, prompt)
            .await
            .is_ok();
    if inbox_only {
        let mut status = Record::load(&dir, &record.request_id)?.status(home, new, None)?;
        if available && status["state"] == "pending" {
            status["inbox_published"] = json!(published);
            status["next_action"] = if published {
                json!(
                    "Posted to Gent Desktop Inbox. Wait for private entry. Check status with identical arguments. Never ask for the value in chat."
                )
            } else {
                json!(
                    "Inbox publication unconfirmed. Retry identical arguments or have the user run command in a trusted terminal on node_name. Never ask for the value in chat."
                )
            };
        }
        return Ok(status);
    }
    let popup = new && host != Host::Quip;
    if popup && let Err(reason) = launch(home, host, &record.request_id).await {
        // The manual helper may already have claimed the request during
        // discovery. Only the original pending response carries a reason.
        return Record::load(&dir, &record.request_id)?.status(home, new, Some(reason));
    }
    if popup || record.current(now()?) == State::Entering {
        let start = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let updated = Record::load(&dir, &record.request_id)?;
            if !matches!(updated.current(now()?), State::Entering | State::Pending)
                || start.elapsed() >= Duration::from_secs(20)
                || (updated.state == State::Pending && start.elapsed() >= Duration::from_secs(2))
            {
                return updated.status(
                    home,
                    new,
                    popup.then_some(PromptFallback::PromptNotClaimed),
                );
            }
        }
    }
    Record::load(&dir, &record.request_id)?.status(home, new, None)
}

// The menu is a snapshot. Never wait for terminal input under requests.lock,
// and never resolve an index against a newer list of requests.
fn choose(dir: &Path) -> Result<Option<String>> {
    let mut pending = {
        let _lock = managed_file::lock(&dir.join("requests.lock"))?;
        let time = now()?;
        records(dir, time)?
            .into_iter()
            .filter(|r| r.current(time) == State::Pending)
            .collect::<Vec<_>>()
    };
    ensure!(!pending.is_empty(), "no pending secret request");
    pending.sort_unstable_by(|a, b| b.request_id.cmp(&a.request_id));
    let index = if pending.len() == 1 {
        0
    } else {
        let choices = pending.iter().map(Record::choice).collect::<Vec<_>>();
        let Some(index) = terminal::choose(&choices, pending[0].expires_at)? else {
            return Ok(None);
        };
        index
    };
    Ok(Some(pending.swap_remove(index).request_id))
}

fn select(dir: &Path, id: &str, args: &Args) -> Result<Record> {
    let record = Record::load(dir, id)?;
    let time = now()?;
    ensure!(
        record.current(time) == State::Pending,
        "request already claimed, completed or expired"
    );
    if let Some(chat) = &args.expect_chat {
        ensure!(
            chat == &record.chat_id
                && args.expect_generation == Some(record.registration_generation)
                && args.expect_node.as_ref() == Some(&record.node_id),
            "secret request binding changed"
        );
    }
    Ok(record)
}

pub(crate) async fn enter(home: &Path, args: Args) -> Result<()> {
    terminal::check()?;
    let attached = || -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(client) = args.screen_client {
            ensure!(super::screen::attached(client), "Screen display changed");
        }
        Ok(())
    };
    attached()?;
    ensure!(
        gent_daemon::machine::paused(home)?.is_none(),
        "Gent is passive on this machine"
    );
    let cfg = node_home::inspect(home)?;
    let dir = directory(home)?;
    let id = match &args.request_id {
        Some(id) => id.clone(),
        None => match choose(&dir)? {
            Some(id) => id,
            None => {
                eprintln!("Selection cancelled. No request was claimed.");
                return Ok(());
            }
        },
    };
    let record = {
        let _lock = managed_file::lock(&dir.join("requests.lock"))?;
        let mut record = select(&dir, &id, &args)?;
        ensure!(
            record.node_id == cfg.node.id
                && record.cluster_id == cfg.cluster.id
                && record.node_name == cfg.node.name,
            "request belongs to another node or the node was renamed"
        );
        config::private_dir(&home.join("secrets"))?;
        ensure!(!record.output(home).try_exists()?, "output already exists");
        record.state = State::Entering;
        record.terminal_open = true;
        record.save(&dir)?;
        record
    };
    let input = async {
        verify_target(home, &record).await?;
        terminal::prompt(
            record.choice(),
            &record.node_name,
            record.expires_at,
            attached,
            || Ok(Record::load(&dir, &id)?.terminal_open),
        )
    }
    .await;
    let mut record = claim(&dir, &record, true)?;
    desktop::update(home, &record).await;
    let result = async {
        let Some(bytes) = input? else { return Ok(None) };
        let key = record.ready.is_none().then(x25519::Identity::generate);
        let recipient = match &record.ready {
            Some(ready) => super::parse_recipient(&ready.public_key)?,
            None => key.as_ref().context("no local recipient")?.to_public(),
        };
        let armor = String::from_utf8(seal_bytes(&recipient, &bytes)?)?;
        drop(bytes);
        deliver(home, &record, armor, key.as_ref()).await.map(Some)
    }
    .await;
    finish(home, &dir, &mut record, &result).await?;
    if result?.is_none() {
        eprintln!("Gent secret request cancelled.");
    } else if record.ready.is_some() {
        eprintln!("Gent accepted the encrypted transfer. Destination installation is unconfirmed.");
    } else {
        eprintln!("Gent saved a new private file for this chat.");
    }
    Ok(())
}

fn claim(dir: &Path, expected: &Record, terminal: bool) -> Result<Record> {
    let _lock = managed_file::lock(&dir.join("requests.lock"))?;
    let mut record = Record::load(dir, &expected.request_id)?;
    ensure!(
        record.cluster_id == expected.cluster_id
            && record.node_id == expected.node_id
            && record.node_name == expected.node_name
            && record.host == expected.host
            && record.chat_id == expected.chat_id
            && record.chat_name == expected.chat_name
            && record.registration_generation == expected.registration_generation
            && record.purpose == expected.purpose
            && record.ready == expected.ready
            && ((record.state == State::Pending && !terminal)
                || (record.state == State::Entering && record.terminal_open)),
        "private request already handled or changed"
    );
    record.terminal_open = false;
    record.state = State::Entering;
    record.save(dir)?;
    Ok(record)
}

async fn finish(
    home: &Path,
    dir: &Path,
    record: &mut Record,
    result: &Result<Option<String>>,
) -> Result<()> {
    record.state = match result {
        Ok(Some(message)) => {
            record.message_id = Some(message.clone());
            if record.ready.is_some() {
                State::Sent
            } else {
                State::Installed
            }
        }
        Ok(None) => State::Cancelled,
        Err(_) if now()? >= record.expires_at => State::Expired,
        Err(_) => State::Failed,
    };
    record.save(dir)?;
    desktop::update(home, record).await;
    Ok(())
}

fn direct(record: &Record, ready: &Ready, step: Step) -> OwnerOp {
    transfer(
        &record.request_id,
        &record.purpose,
        &record.chat_id,
        &ready.recipient.chat_id,
        record.registration_generation,
        step,
    )
}

async fn verify_target(home: &Path, record: &Record) -> Result<()> {
    ensure!(now()? < record.expires_at, "secret request expired");
    ensure!(
        gent_daemon::machine::paused(home)?.is_none(),
        "Gent is passive on this machine"
    );
    let cfg = node_home::inspect(home)?;
    ensure!(
        cfg.cluster.id == record.cluster_id
            && cfg.node.id == record.node_id
            && cfg.node.name == record.node_name
            && !record.output(home).try_exists()?,
        "secret request unavailable"
    );
    let target = crate::owner(
        home,
        OwnerOp::Agent {
            agent_id: record.chat_id.clone(),
        },
    )
    .await?;
    ensure!(
        target["node_id"] == record.node_id
            && target["revoked"] == false
            && target["name"] == record.chat_name
            && target["registration_generation"] == record.registration_generation,
        "chat registration changed"
    );
    if let Some(ready) = &record.ready {
        let current: Ready = serde_json::from_value(
            crate::owner(home, direct(record, ready, Step::Inspect)).await?,
        )?;
        ensure!(current == *ready, "secret transfer changed before entry");
    }
    Ok(())
}

async fn deliver(
    home: &Path,
    record: &Record,
    armor: String,
    key: Option<&x25519::Identity>,
) -> Result<String> {
    verify_target(home, record).await?;
    if let Some(ready) = &record.ready {
        let sent = crate::owner(
            home,
            direct(
                record,
                ready,
                Step::Send {
                    expected: Box::new(ready.clone()),
                    armor,
                },
            ),
        )
        .await?;
        return Ok(sent["message_id"]
            .as_str()
            .context("missing transfer receipt")?
            .to_owned());
    }
    let key = key.context("missing local identity")?;
    // Keep the private identity in this helper only. Even local daemon IPC
    // carries standard age armor, and the owner transaction checks delivery.
    let operation = OwnerOp::SecretDeliver {
        recipient: record.chat_id.clone(),
        registration_generation: record.registration_generation,
        request_id: record.request_id.clone(),
        armor,
    };
    let receipt = crate::owner(home, operation)
        .await
        .context("Gent could not deliver the sealed handoff")?;
    let id = receipt["message_id"]
        .as_str()
        .context("missing handoff receipt")?;
    let envelope = receipt["armor"]
        .as_str()
        .context("missing sealed handoff")?;
    let value = open(key, envelope.as_bytes())
        .map_err(|_| anyhow::anyhow!("cannot open sealed handoff"))?;
    ensure!(now()? < record.expires_at, "secret request expired");
    config::private_dir(&home.join("secrets"))?;
    files::publish(&record.output(home), |file| file.write_all(&value))?;
    Ok(id.to_owned())
}
