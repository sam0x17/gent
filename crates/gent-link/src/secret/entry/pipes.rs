//! Durable, value-free operation claims. A poll can never launch a second
//! child, recreate a file or substitute a new viewer after a disconnect.
pub(crate) mod offer;
use super::*;
use gent_daemon::tunnel::{
    self, Action,
    private::{self, Reply, Start},
};
use gent_protocol::secret_handoff::{
    EntryAction as Op, MAX_SECRET_BYTES, PrivateKind, PrivateRoute,
};
use tokio::{
    net::UnixStream,
    time::{sleep, timeout},
};

pub(crate) fn show_tool() -> Tool {
    serde_json::from_value(json!({
        "name":"gent_secret_show",
        "description":"Only when the user explicitly asks to see a secret. Offer a temporary peek with Reveal and Copy in Gent Desktop. Use secret_id for this chat's installed Gent secret. For an existing private file or local value use pipe=true instead, then feed the returned gent secret offer command through a trusted pipe or --input FILE. Never include a value, path or command in this tool. Keep the original file and transfer intact. Use a fresh request_id from gent_request_ids and repeat identical arguments for status. No value returns to chat.",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["request_id","purpose"],"properties":{
            "secret_id":{"type":"string","format":"uuid","description":"This chat's original installed Gent request ID. Omit for pipe."},
            "pipe":{"type":"boolean","description":"Use true instead of secret_id for an authorized local source."},
            "request_id":{"type":"string","format":"uuid"},
            "purpose":{"type":"string","minLength":1,"maxLength":48,"description":"Public label. Letters, digits, spaces and ._/- only."}
        }}
    })).expect("private viewer schema")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Show {
    request_id: String,
    purpose: String,
    secret_id: Option<String>,
    #[serde(default)]
    pipe: bool,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Destination {
    Desktop,
    Chat,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Pipe {
    SecretSend {
        node: String,
        command: Vec<String>,
        request_id: String,
        purpose: String,
        message: Option<String>,
        url: Option<String>,
        login_host: Option<String>,
        newline: Option<bool>,
    },
    SecretReceive {
        node: String,
        command: Vec<String>,
        request_id: String,
        purpose: String,
        destination: Destination,
    },
}

enum Work {
    Send {
        node: String,
        command: Vec<String>,
        prompt: EntryPrompt,
        login_host: Option<String>,
        newline: bool,
    },
    Receive {
        node: String,
        command: Vec<String>,
        destination: Destination,
    },
    Show {
        source: PathBuf,
    },
    LocalPipe,
}

#[derive(Serialize, Deserialize)]
struct Job {
    cluster: String,
    local: Endpoint,
    id: String,
    digest: [u8; 32],
    purpose: String,
    expires: u64,
    state: Phase,
    install: bool,
    published: bool,
    stage: Stage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input_key: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Stage {
    ShellAccess,
    StartCommand,
    DesktopPublication,
    PrivateEntry,
    Submission,
    DesktopClaim,
    PrivateFile,
    LocalSource,
    PrivateOutput,
    ViewerDelivery,
}

#[derive(Serialize, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Starting,
    AwaitingSource,
    Pending,
    Submitted,
    Completed,
    Installed,
    Offered,
    Failed,
    Expired,
}

impl Job {
    fn save(&self, home: &Path) -> Result<()> {
        config::write_private(&job_path(home, &self.id), &serde_json::to_vec(self)?)
    }
    fn read(home: &Path, id: &str) -> Result<Self> {
        let read = || files::read(&job_path(home, id), 8192, true);
        Ok(serde_json::from_slice(&read().or_else(|_| read())?)?)
    }
    fn status(&self, home: &Path, created: bool) -> Result<Value> {
        let state = if matches!(
            self.state,
            Phase::Pending | Phase::Starting | Phase::Submitted | Phase::AwaitingSource
        ) && now()? >= self.expires
        {
            Phase::Expired
        } else {
            self.state
        };
        let mut data = json!({"request_id":self.id,"created":created,"state":state,"expires_at":self.expires,"inbox_published":self.published,
        "next_action":match state{
            Phase::Starting=>"Preparing the private command. Poll with identical arguments. Never retry with a different ID.",
            Phase::AwaitingSource=>"Supply one authorized value to the returned command on this chat’s node via a private pipe or --input FILE. Never use literals, shell tracing or output in chat. Then poll this request with identical arguments.",
            Phase::Pending=>"Use the private card in Gent Desktop. Keep the connector running. Poll with identical arguments. Never request values in chat.",
            Phase::Submitted=>"Submission is in progress. Poll with identical arguments. Do not resend.",
            Phase::Completed=>"The command exited successfully. Verify application success separately.",
            Phase::Installed=>"Use the private file by path. Never print or read it into chat.",
            Phase::Offered=>"Sealed for the requesting Desktop. This does not prove the user viewed or copied it.",
            Phase::Failed|Phase::Expired=>"Operation failed, expired or was interrupted. Delivery may be unconfirmed. Do not replay. Verify the application before requesting new authorization."
        }});
        if matches!(state, Phase::Expired | Phase::Failed) {
            data["last_stage"] = json!(self.stage);
            if self.stage == Stage::ShellAccess {
                data["next_action"] = json!(
                    "Check Gent Shell status for this chat and update both nodes. No private command started."
                );
            }
        }
        if state == Phase::AwaitingSource {
            data["command"] = json!(format!("gent secret offer {}", self.id));
            data["node_name"] = json!(self.local.node_name);
        }
        if self.install && state == Phase::Installed {
            data["secret_id"] = json!(self.id);
            data["path"] = json!(home.join("secrets").join(&self.id));
        }
        Ok(data)
    }

    fn ready(&self, key: String) -> Ready {
        Ready {
            cluster_id: self.cluster.clone(),
            collector: self.local.clone(),
            recipient: self.local.clone(),
            public_key: key,
            purpose: self.purpose.clone(),
            request_id: self.id.clone(),
        }
    }
    async fn publish(
        &mut self,
        home: &Path,
        ready: &Ready,
        route: PrivateRoute,
        prompt: Option<EntryPrompt>,
    ) -> Result<()> {
        self.stage = Stage::DesktopPublication;
        op(
            home,
            Op::Publish {
                ready: ready.clone(),
                route: Some(route),
                prompt,
            },
        )
        .await?;
        self.published = true;
        self.state = Phase::Pending;
        self.save(home)
    }
    async fn finish(&self, home: &Path, state: State) {
        for _ in 0..3 {
            if op(
                home,
                Op::State {
                    chat: self.local.chat_id.clone(),
                    request_id: self.id.clone(),
                    state,
                },
            )
            .await
            .is_ok()
            {
                break;
            }
            sleep(Duration::from_millis(400)).await;
        }
    }
}

fn job_path(home: &Path, id: &str) -> PathBuf {
    home.join("private-operations").join(id)
}
async fn op(home: &Path, action: Op) -> Result<Value> {
    crate::owner(
        home,
        OwnerOp::SecretEntry {
            action: Box::new(action),
        },
    )
    .await
}

pub(crate) async fn show(
    home: &Path,
    host: Host,
    credential: String,
    args: Value,
) -> Result<Value> {
    let Show {
        request_id,
        purpose,
        secret_id,
        pipe,
    } = serde_json::from_value(args.clone())
        .map_err(|_| anyhow::anyhow!("expected request_id, purpose and secret_id or pipe"))?;
    ensure!(
        pipe != secret_id.is_some() && !args.get("secret_id").is_some_and(Value::is_null),
        "choose secret_id or pipe=true"
    );
    let (cluster, local) = identity(home, credential.clone()).await?;
    let Some(secret_id) = secret_id else {
        let job = Job::new(cluster, local, request_id, purpose, &args, false)?;
        return begin(home, credential, job, Work::LocalPipe).await;
    };
    issued(&secret_id)?;
    let installed = Job::read(home, &secret_id).is_ok_and(|j| {
        j.id == secret_id
            && j.install
            && j.state == Phase::Installed
            && j.local == local
            && j.cluster == cluster
    }) || Record::load(&home.join("secret-requests"), &secret_id).is_ok_and(|r| {
        r.state == State::Installed
            && r.cluster_id == cluster
            && r.chat_id == local.chat_id
            && r.registration_generation == local.generation
            && r.node_id == local.node_id
            && r.host == host
    }) || receiver::installed(home, &secret_id, &local, &cluster, host);
    ensure!(installed, "no installed secret for this chat");
    let source = home.join("secrets").join(secret_id);
    let job = Job::new(cluster, local, request_id, purpose, &args, false)?;
    begin(home, credential, job, Work::Show { source }).await
}

impl Job {
    fn new(
        cluster: String,
        local: Endpoint,
        id: String,
        purpose: String,
        args: &Value,
        install: bool,
    ) -> Result<Self> {
        ensure!(valid_purpose(&purpose), "use a short public purpose");
        let expires = issued(&id)? + LIFETIME;
        Ok(Self {
            cluster,
            local,
            id,
            purpose,
            expires,
            install,
            digest: Sha256::digest(serde_json::to_vec(args)?).into(),
            state: Phase::Starting,
            published: false,
            stage: Stage::ShellAccess,
            input_key: None,
        })
    }
}

pub(crate) async fn shell(home: &Path, credential: String, args: Value) -> Result<Value> {
    let pipe: Pipe = serde_json::from_value(args.clone())
        .map_err(|_| anyhow::anyhow!("invalid private pipe arguments"))?;
    let (id, purpose, work) = match pipe {
        Pipe::SecretSend {
            node,
            command,
            request_id,
            purpose,
            message,
            url,
            login_host,
            newline,
        } => {
            check_command(&node, &command)?;
            let prompt = EntryPrompt { message, url };
            ensure!(
                (prompt.message.is_none() && prompt.url.is_none()) || prompt.valid(),
                "invalid public instructions or URL"
            );
            if let Some(host) = &login_host {
                ensure!(
                    prompt.url.is_none()
                        && !host.is_empty()
                        && host.len() <= 253
                        && host.bytes().all(|b| b.is_ascii_lowercase()
                            || b.is_ascii_digit()
                            || b".-".contains(&b)),
                    "use a single exact sign-in hostname"
                );
            }
            (
                request_id,
                purpose,
                Work::Send {
                    node,
                    command,
                    prompt,
                    login_host,
                    newline: newline.unwrap_or(true),
                },
            )
        }
        Pipe::SecretReceive {
            node,
            command,
            request_id,
            purpose,
            destination,
        } => {
            check_command(&node, &command)?;
            (
                request_id,
                purpose,
                Work::Receive {
                    node,
                    command,
                    destination,
                },
            )
        }
    };
    let (cluster, local) = identity(home, credential.clone()).await?;
    let job = Job::new(
        cluster,
        local,
        id,
        purpose,
        &args,
        matches!(
            work,
            Work::Receive {
                destination: Destination::Chat,
                ..
            }
        ),
    )?;
    begin(home, credential, job, work).await
}

fn check_command(node: &str, command: &[String]) -> Result<()> {
    ensure!(
        (1..=256).contains(&node.len()) && private::valid_command(command),
        "choose a node and absolute executable with public arguments"
    );
    Ok(())
}

async fn begin(home: &Path, credential: String, mut job: Job, work: Work) -> Result<Value> {
    let dir = home.join("private-operations");
    config::private_dir(&dir)?;
    {
        let _lock = managed_file::lock(&dir.join("requests.lock"))?;
        if job_path(home, &job.id).try_exists()? {
            let old = Job::read(home, &job.id)?;
            ensure!(
                old.id == job.id
                    && old.digest == job.digest
                    && old.local == job.local
                    && old.cluster == job.cluster,
                "request binding changed"
            );
            return old.status(home, false);
        }
        // Serialize against both legacy request types, which may share
        // an ID with each other for a two-chat transfer, never with a pipe.
        let requests = directory(home)?;
        let receivers = home.join("secret-receivers");
        config::private_dir(&receivers)?;
        let _requests = managed_file::lock(&requests.join("requests.lock"))?;
        let _receivers = managed_file::lock(&receivers.join("receivers.lock"))?;
        let time = now()?;
        ensure!(
            job.expires > time && job.expires <= time + LIFETIME + 60,
            "use a fresh UUIDv7 from gent_request_ids"
        );
        let mut recent = 0;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Ok(stamp) = issued(&name) {
                if stamp + RETAIN < time {
                    if !home.join("secrets").join(&name).try_exists()? {
                        fs::remove_file(entry.path())?;
                    }
                } else {
                    recent += 1;
                }
            }
        }
        ensure!(recent < 1024, "too many recent private operations");
        ensure!(
            !home.join("secret-requests").join(&job.id).try_exists()?
                && !home.join("secret-receivers").join(&job.id).try_exists()?
                && !home.join("secrets").join(&job.id).try_exists()?,
            "request ID already used"
        );
        if let Work::Show { source } = &work {
            ensure!(source.try_exists()?, "private file unavailable");
        }
        // Commit before opening a shell, including when a connector is retired.
        job.save(home)?;
    }
    let id = job.id.clone();
    let base = home.to_owned();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let limit = Duration::from_secs(job.expires.saturating_sub(now().unwrap_or(u64::MAX)));
        let mut started = Some(tx);
        let result = timeout(
            limit,
            execute(&base, credential, &mut job, work, &mut started),
        )
        .await;
        job.state = match result {
            Ok(Ok(state)) => state,
            Err(_) => Phase::Expired,
            Ok(Err(_)) => Phase::Failed,
        };
        job.input_key = None;
        let _ = job.save(&base);
        drop(started);
        if job.published && job.state != Phase::Offered {
            job.finish(
                &base,
                match job.state {
                    Phase::Expired => State::Expired,
                    Phase::Completed => State::Installed,
                    _ => State::Failed,
                },
            )
            .await;
        }
    });
    let _ = timeout(Duration::from_secs(2), rx).await;
    Job::read(home, &id)?.status(home, true)
}

async fn connect(
    home: &Path,
    cred: &str,
    node: String,
    action: Action,
) -> Result<(Value, UnixStream)> {
    let (view, socket) = tunnel::connect(
        home,
        tunnel::Request {
            node: Some(node),
            chat: true,
            credential: cred.into(),
            action,
        },
    )
    .await?;
    ensure!(
        view["state"] == "allowed" && view["node"].is_string() && view["node_name"].is_string(),
        "private Shell unavailable"
    );
    Ok((view, socket))
}

fn route(view: &Value, kind: PrivateKind, program: &str) -> PrivateRoute {
    PrivateRoute {
        kind,
        node_name: view["node_name"].as_str().unwrap().into(),
        node_id: view["node"].as_str().unwrap().into(),
        program: Some(program.into()),
    }
}

// A busy daemon can briefly decline status reads. Retrying only the
// lookup cannot create a second command, response, or viewer.
async fn poll(home: &Path, query: Op) -> Result<String> {
    let mut failures = 0;
    loop {
        match op(home, query.clone()).await {
            Ok(Value::String(data)) => return Ok(data),
            Ok(Value::Null) => failures = 0,
            Err(_) if failures < 4 => failures += 1,
            _ => anyhow::bail!("private request unavailable"),
        }
        sleep(Duration::from_millis(500)).await;
    }
}

async fn produce(
    job: &mut Job,
    home: &Path,
    credential: &str,
    node: String,
    command: Vec<String>,
    public_key: String,
    expected: Option<&PrivateRoute>,
) -> Result<String> {
    job.stage = Stage::ShellAccess;
    let (info, mut pipe) = connect(home, credential, node, Action::Private {}).await?;
    if let Some(signed) = expected {
        ensure!(
            route(&info, PrivateKind::ShellOutput, &command[0]) == *signed,
            "private destination changed"
        );
    }
    job.stage = Stage::PrivateOutput;
    private::send(
        &mut pipe,
        &Start::Produce {
            command,
            public_key,
        },
    )
    .await?;
    let Reply::Sealed { armor } = private::read(&mut pipe).await? else {
        anyhow::bail!("private command failed")
    };
    Ok(armor)
}

async fn execute(
    home: &Path,
    credential: String,
    job: &mut Job,
    work: Work,
    started: &mut Option<tokio::sync::oneshot::Sender<()>>,
) -> Result<Phase> {
    match work {
        Work::Send {
            node,
            command,
            mut prompt,
            login_host,
            newline,
        } => {
            let (view, mut pipe) = connect(home, &credential, node, Action::Private {}).await?;
            job.stage = Stage::StartCommand;
            let route = route(&view, PrivateKind::ShellInput, &command[0]);
            private::send(
                &mut pipe,
                &Start::Consume {
                    command,
                    login_host: login_host.clone(),
                    newline,
                },
            )
            .await?;
            let Reply::Ready { public_key, url } = private::read(&mut pipe).await? else {
                anyhow::bail!("command not ready")
            };
            super::super::parse_recipient(&public_key)?;
            match (login_host, url) {
                (Some(host), Some(link)) if private::public_link(&link, &host) => {
                    prompt.url = Some(link)
                }
                (None, None) => (),
                _ => anyhow::bail!("link mismatch"),
            }
            let prompt = (prompt.message.is_some() || prompt.url.is_some()).then_some(prompt);
            let ready = job.ready(public_key);
            job.publish(home, &ready, route, prompt).await?;
            drop(started.take());
            job.stage = Stage::PrivateEntry;
            let collect = poll(
                home,
                Op::Collect {
                    pipe: true,
                    ready: ready.clone(),
                },
            );
            let armor = tokio::select! {
                _=private::read::<Reply>(&mut pipe)=>anyhow::bail!("command ended"),
                value=collect=>value?,
            };
            let (cluster, current) = identity(home, credential).await?;
            ensure!(
                current == job.local && cluster == job.cluster && now()? < job.expires,
                "request changed"
            );
            job.stage = Stage::Submission;
            job.state = Phase::Submitted;
            job.save(home)?;
            op(
                home,
                Op::State {
                    chat: job.local.chat_id.clone(),
                    request_id: job.id.clone(),
                    state: State::Entering,
                },
            )
            .await?;
            private::send(&mut pipe, &armor).await?;
            ensure!(
                matches!(
                    private::read::<Reply>(&mut pipe).await?,
                    Reply::Finished { success: true }
                ),
                "command unsuccessful"
            );
            Ok(Phase::Completed)
        }
        Work::Receive {
            node,
            command,
            destination: Destination::Chat,
        } => {
            let key = x25519::Identity::generate();
            let armor = produce(
                job,
                home,
                &credential,
                node,
                command,
                key.to_public().to_string(),
                None,
            )
            .await?;
            let (cluster, current) = identity(home, credential).await?;
            ensure!(
                current == job.local && cluster == job.cluster && now()? < job.expires,
                "request changed"
            );
            job.stage = Stage::PrivateFile;
            let value = open(&key, armor.as_bytes())?;
            config::private_dir(&home.join("secrets"))?;
            files::publish(&home.join("secrets").join(&job.id), |f| f.write_all(&value))?;
            Ok(Phase::Installed)
        }
        source => {
            let supplied = if matches!(source, Work::LocalPipe) {
                Some(offer::receive(home, job, started).await?)
            } else {
                None
            };
            let route = match &source {
                Work::Show { .. } | Work::LocalPipe => PrivateRoute {
                    kind: PrivateKind::Show,
                    node_id: job.local.node_id.clone(),
                    node_name: job.local.node_name.clone(),
                    program: None,
                },
                Work::Receive { node, command, .. } => {
                    let (info, _) =
                        connect(home, &credential, node.clone(), Action::Status {}).await?;
                    route(&info, PrivateKind::ShellOutput, &command[0])
                }
                _ => unreachable!(),
            };
            let node = route.node_id.clone();
            let ready = job.ready(String::new());
            job.publish(home, &ready, route.clone(), None).await?;
            drop(started.take());
            job.stage = Stage::DesktopClaim;
            let key = poll(
                home,
                Op::Viewer {
                    ready: ready.clone(),
                },
            )
            .await?;
            super::super::parse_recipient(&key)?;
            let (cluster, current) = identity(home, credential.clone()).await?;
            ensure!(
                current == job.local && cluster == job.cluster && now()? < job.expires,
                "request changed"
            );
            let armor = match source {
                Work::Show { .. } | Work::LocalPipe => {
                    job.stage = Stage::PrivateFile;
                    let value = if let Work::Show { source } = source {
                        files::read(&source, MAX_SECRET_BYTES, true)?
                    } else {
                        supplied.context("missing private source")?.open()?
                    };
                    offer::check(&value)?;
                    let recipient = super::super::parse_recipient(&key)?;
                    String::from_utf8(seal_bytes(&recipient, &value)?)?
                }
                Work::Receive { command, .. } => {
                    produce(
                        job,
                        home,
                        &credential,
                        node,
                        command,
                        key.clone(),
                        Some(&route),
                    )
                    .await?
                }
                _ => unreachable!(),
            };
            job.stage = Stage::ViewerDelivery;
            op(
                home,
                Op::DeliverView {
                    ready,
                    public_key: key,
                    armor,
                },
            )
            .await?;
            Ok(Phase::Offered)
        }
    }
}

#[cfg(test)]
mod tests;
