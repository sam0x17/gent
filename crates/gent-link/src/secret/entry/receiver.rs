//! The receiving host owns the one-use identity. Neither MCP caller supplies
//! a key or a filesystem path. Only the selected chat can install a delivery.
use super::*;
use age::secrecy::ExposeSecret;
use zeroize::{Zeroize, Zeroizing};

pub(crate) fn tools() -> [Tool; 2] {
    let id = json!({"type":"string","format":"uuid"});
    [
        json!({
            "name":"gent_secret_prepare",
            "description":"After user authorization and checking the intended consumer is ready, prepare to receive one secret here from another native chat. Give its exact collector chat ID, a public purpose and fresh UUIDv7 from gent_request_ids. Gent sends readiness to that chat. Keep request_id for gent_secret_accept. Never supply a key, value or path.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["request_id","collector","purpose"],"properties":{
                "request_id":id, "collector":id, "purpose":{"type":"string","minLength":1,"maxLength":48}
            }}
        }),
        json!({
            "name":"gent_secret_accept",
            "description":"Install a previously prepared encrypted delivery for this native chat. Supply only the original gent_secret_prepare request_id. Use the returned private file by path. Never read it into chat. Confirm application success independently. Retrying never recreates the file.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["request_id"],"properties":{"request_id":id}}
        })
    ].map(|v| serde_json::from_value(v).expect("receiver tool schema"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    request_id: String,
    collector: String,
    purpose: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Accept {
    request_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receiver {
    request_id: String,
    purpose: String,
    collector: String,
    recipient: Endpoint,
    cluster_id: String,
    host: Host,
    key: String,
    installed: Option<String>,
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl Receiver {
    fn save(&self, dir: &Path) -> Result<()> {
        config::write_private(
            &dir.join(&self.request_id),
            &Zeroizing::new(serde_json::to_vec(self)?),
        )
    }

    fn load(dir: &Path, id: &str, local: &Endpoint, cluster: &str, host: Host) -> Result<Self> {
        let bytes = files::read(&dir.join(id), 4096, true)
            .context("no prepared receiver for this request")?;
        let record: Self = serde_json::from_slice(&bytes).context("invalid secret receiver")?;
        ensure!(
            record.request_id == id
                && record.recipient == *local
                && record.cluster_id == cluster
                && record.host == host,
            "secret receiver unavailable or changed"
        );
        Ok(record)
    }

    fn identity(&self) -> Result<x25519::Identity> {
        self.key.parse().ok().context("missing private receiver")
    }

    fn operation(&self, step: Step) -> OwnerOp {
        transfer(
            &self.request_id,
            &self.purpose,
            &self.collector,
            &self.recipient.chat_id,
            self.recipient.generation,
            step,
        )
    }
}

// Called under the receiver lock. Erase abandoned keys on the next use
// even if the requesting host exited before the expiry timer ran.
fn prune(dir: &Path, time: u64) -> Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str() else { continue };
        let Ok(stamp) = issued(id) else { continue };
        if stamp + LIFETIME <= time {
            let record =
                serde_json::from_slice::<Receiver>(&files::read(&entry.path(), 4096, true)?)?;
            if record.installed.is_none() || stamp + RETAIN <= time {
                if record.installed.is_none() || !dir.join("../secrets").join(id).try_exists()? {
                    fs::remove_file(entry.path())?;
                }
                continue;
            }
        }
        count += 1;
    }
    Ok(count)
}

fn expire(dir: PathBuf, expires: u64) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(
            expires.saturating_sub(now().unwrap_or(expires)) + 1,
        ))
        .await;
        if dir.is_dir()
            && let Ok(_lock) = managed_file::lock(&dir.join("receivers.lock"))
            && let Ok(time) = now()
        {
            let _ = prune(&dir, time);
        }
    });
}

pub(crate) async fn run(
    home: &Path,
    host: Host,
    credential: String,
    operation: &str,
    arguments: Value,
) -> Result<Value> {
    let (id, prepare) = if operation == "secret_prepare" {
        let input: Prepare = serde_json::from_value(arguments)
            .map_err(|_| anyhow::anyhow!("expected request_id, collector and purpose"))?;
        ensure!(
            valid_purpose(&input.purpose)
                && Uuid::parse_str(&input.collector)
                    .is_ok_and(|v| v.to_string() == input.collector && !v.is_nil()),
            "invalid collector or purpose"
        );
        (input.request_id.clone(), Some(input))
    } else {
        let input: Accept = serde_json::from_value(arguments)
            .map_err(|_| anyhow::anyhow!("expected request_id"))?;
        (input.request_id, None)
    };
    let expires = issued(&id)? + LIFETIME;
    let (cluster, local) = identity(home, credential.clone()).await?;
    let dir = home.join("secret-receivers");
    config::private_dir(&dir)?;
    let output = home.join("secrets").join(&id);
    let lock = || managed_file::lock(&dir.join("receivers.lock"));
    let load = || Receiver::load(&dir, &id, &local, &cluster, host);
    let receiver = {
        let _guard = lock()?;
        ensure!(
            !home.join("private-operations").join(&id).try_exists()?,
            "request ID already used"
        );
        let time = now()?;
        let count = prune(&dir, time)?;
        if let Some(p) = &prepare {
            ensure!(
                expires > time && expires <= time + LIFETIME + 60 && p.collector != local.chat_id,
                "expired or invalid secret receiver"
            );
            if !dir.join(&id).try_exists()? {
                ensure!(count < 1024, "too many recent secret receivers");
                config::private_dir(&home.join("secrets"))?;
                ensure!(!output.try_exists()?, "destination already exists");
                let key = x25519::Identity::generate();
                Receiver {
                    request_id: id.clone(),
                    purpose: p.purpose.clone(),
                    collector: p.collector.clone(),
                    recipient: local.clone(),
                    cluster_id: cluster.clone(),
                    host,
                    key: key.to_string().expose_secret().to_owned(),
                    installed: None,
                }
                .save(&dir)?;
                expire(dir.clone(), expires);
            }
        }
        load()?
    };
    if let Some(p) = prepare {
        ensure!(
            receiver.collector == p.collector
                && receiver.purpose == p.purpose
                && receiver.installed.is_none(),
            "secret receiver changed or already used"
        );
        let public_key = receiver.identity()?.to_public().to_string();
        let result = crate::owner(home, receiver.operation(Step::Prepare { public_key })).await?;
        return Ok(
            json!({"state":"prepared", "request_id":id, "collector":p.collector,
            "recipient":local.chat_id, "purpose":p.purpose, "expires_at":expires,
            "message_id":result["message_id"], "duplicate":result["duplicate"],
            "next_action":"Wait for encrypted delivery, then call gent_secret_accept with this request_id. Preparation does not verify the consuming application."}),
        );
    }
    let message_id = if let Some(done) = &receiver.installed {
        done.clone()
    } else {
        ensure!(now()? < expires, "secret receiver expired");
        let key = receiver.identity()?;
        let response = crate::owner(
            home,
            receiver.operation(Step::Accept {
                public_key: key.to_public().to_string(),
            }),
        )
        .await?;
        let message = response["message_id"]
            .as_str()
            .context("missing delivery receipt")?;
        let _guard = lock()?;
        let mut current = load()?;
        if let Some(done) = &current.installed {
            ensure!(done == message, "secret delivery changed");
        } else {
            ensure!(
                current.key == receiver.key && now()? < expires,
                "receiver expired or changed"
            );
            let value = open(
                &key,
                response["armor"]
                    .as_str()
                    .context("missing envelope")?
                    .as_bytes(),
            )
            .map_err(|_| anyhow::anyhow!("invalid secret delivery"))?;
            config::private_dir(&home.join("secrets"))?;
            files::publish(&output, |f| f.write_all(&value))?;
            current.key.zeroize();
            current.installed = Some(message.to_owned());
            current.save(&dir)?;
        }
        message.to_owned()
    };
    let acknowledged = gent_daemon::request(
        home,
        Request::Agent {
            credential,
            action: AgentOp::Ack {
                message_id: message_id.clone(),
            },
        },
    )
    .await
    .is_ok();
    Ok(
        json!({"state":"installed","request_id":id, "message_id":message_id, "acknowledged":acknowledged,
        "path":output, "collector":receiver.collector,
        "next_action":"Use only by path. This receipt confirms past installation, not application use. Do not display the value."}),
    )
}

pub(super) fn installed(
    home: &Path,
    id: &str,
    local: &Endpoint,
    cluster: &str,
    host: Host,
) -> bool {
    Receiver::load(&home.join("secret-receivers"), id, local, cluster, host)
        .is_ok_and(|r| r.installed.is_some())
}
