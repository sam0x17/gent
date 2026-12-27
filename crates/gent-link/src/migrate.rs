//! One owner-driven move for CLI and Desktop. SSH is the authenticated copy
//! channel. Only fixed commands are passed to the shell. All inputs are framed.
use crate::{
    integration::migration::{Association, Project, Target},
    web::suspension::Progress,
};
use anyhow::{Context, Result, bail, ensure};
use gent_daemon::config;
use gent_protocol::{
    Migration, OwnerOp,
    directory::{self, Entry, NodeKind},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{self, BufReader, BufWriter, IsTerminal, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};
use uuid::Uuid;
mod receive;
mod tree;

#[derive(clap::Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Options {
    /// Unique Gent conversation name or chat UUID.
    pub conversation: String,
    /// SSH alias or user@host of a different enrolled Gent node.
    pub ssh: String,
    /// New directory on the destination. Prompted for when omitted.
    pub destination: Option<PathBuf>,
    /// Project directory on the source. Detected for Quip.
    #[arg(long)]
    pub source_dir: Option<PathBuf>,
    /// SSH alias for a remote source. Defaults to its Gent node name.
    #[arg(long)]
    pub source_ssh: Option<String>,
    /// Validate both nodes and inventory the project without moving anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Finish an interrupted registration handoff from its original source.
    #[arg(long, value_name = "TRANSFER_ID", conflicts_with_all = ["dry_run","destination","source_dir","source_ssh"])]
    pub resume: Option<Option<Uuid>>,
}

#[derive(Serialize, Deserialize)]
struct Route {
    cluster: String,
    source: String,
    id: String,
    generation: u64,
    options: Options,
}

#[derive(Serialize, Deserialize)]
enum Frame {
    Hello { cluster: String, node: String },
    Progress(String),
    Ready(String),
    Staged,
    Done(Value),
    Error(String),
}

#[derive(Serialize, Deserialize)]
enum Start {
    Move {
        transfer: Uuid,
        destination: PathBuf,
        snapshot: Value,
        association: Association,
        dry_run: bool,
        bytes: u64,
    },
    Resume {
        transfer: Uuid,
        release: Value,
    },
}
fn write(out: &mut impl Write, data: &impl Serialize) -> Result<()> {
    let value = serde_json::to_vec(data)?;
    ensure!(
        value.len() <= gent_protocol::MAX_FRAME_BYTES,
        "migration metadata too large"
    );
    out.write_all(&(value.len() as u32).to_be_bytes())?;
    out.write_all(&value)?;
    Ok(())
}
fn send(out: &mut impl Write, data: &impl Serialize) -> Result<()> {
    write(out, data)?;
    Ok(out.flush()?)
}
fn read<T: DeserializeOwned>(input: &mut impl Read) -> Result<T> {
    let mut len = [0; 4];
    input
        .read_exact(&mut len)
        .context("migration connection closed; check SSH, Gent versions and the remote daemon")?;
    let len = u32::from_be_bytes(len) as usize;
    ensure!(
        len <= gent_protocol::MAX_FRAME_BYTES,
        "unexpected remote output; use a quiet SSH shell with an updated Gent"
    );
    let mut value = vec![0; len];
    input.read_exact(&mut value)?;
    Ok(serde_json::from_slice(&value)?)
}

fn rpc(home: &Path, action: Migration) -> Result<Value> {
    tokio::runtime::Handle::current().block_on(crate::owner(
        home,
        OwnerOp::Migrate {
            action: Box::new(action),
        },
    ))
}

fn validate_ssh(s: &str) -> Result<()> {
    ensure!(
        !s.is_empty()
            && s.len() <= 512
            && !s.starts_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@._-:[]".contains(&b))
            && s.matches('@').count() <= 1
            && !s.starts_with('@')
            && !s.ends_with('@'),
        "use an SSH alias or user@host; configure ports and jump hosts in SSH config"
    );
    Ok(())
}

struct Peer {
    child: Child,
    input: BufReader<ChildStdout>,
    output: BufWriter<ChildStdin>,
    node: String,
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Peer {
    fn connect(ssh: &str, cluster: &str, source: bool) -> Result<Self> {
        validate_ssh(ssh)?;
        let remote = if source {
            r#"export PATH="$PATH:$HOME/.cargo/bin:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin"; exec gent migration-source"#
        } else {
            r#"export PATH="$PATH:$HOME/.cargo/bin:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin"; exec gent migration-receive"#
        };
        let mut child = Command::new("ssh")
            .args([
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ConnectTimeout=15",
                "-o",
                "ServerAliveInterval=15",
                "--",
                ssh,
                remote,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("could not start SSH")?;
        let mut peer = Self {
            input: BufReader::new(child.stdout.take().unwrap()),
            output: BufWriter::new(child.stdin.take().unwrap()),
            child,
            node: String::new(),
        };
        let Frame::Hello {
            cluster: remote,
            node,
        } = peer.next(&|_| {})?
        else {
            bail!("unexpected migration handshake")
        };
        ensure!(
            remote == cluster,
            "SSH destination is in another Gent cluster"
        );
        peer.node = node;
        Ok(peer)
    }

    fn next(&mut self, progress: &dyn Fn(&str)) -> Result<Frame> {
        loop {
            match read(&mut self.input)? {
                Frame::Error(s) => bail!("{}", crate::display::visible(&s)),
                Frame::Progress(s) => progress(&crate::display::visible(&s)),
                other => return Ok(other),
            }
        }
    }

    fn done(&mut self, progress: &dyn Fn(&str)) -> Result<Value> {
        let Frame::Done(result) = self.next(progress)? else {
            bail!("missing migration receipt")
        };
        Ok(result)
    }
}

fn prompt_path(label: &str) -> Result<PathBuf> {
    eprint!("{label}  ");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    ensure!(!line.trim().is_empty(), "directory is required");
    Ok(line.trim().into())
}

pub(crate) async fn execute(
    home: &Path,
    mut options: Options,
    expected: Option<u64>,
    progress: Option<Progress>,
) -> Result<Value> {
    validate_ssh(&options.ssh)?;
    let cfg = config::load(home)?;
    let entries: Vec<Entry> = serde_json::from_value(crate::owner(home, OwnerOp::Agents).await?)?;
    let mut rows = entries.into_iter().filter(|e| {
        !e.retired
            && !e.agent.revoked
            && !directory::service_provider(&e.agent.provider)
            && (e.agent.id == options.conversation
                || e.agent.name.to_lowercase() == options.conversation.to_lowercase())
    });
    let row = rows
        .next()
        .context("active chat not found; check gent chats")?;
    ensure!(
        rows.next().is_none(),
        "ambiguous chat name; use the exact chat ID from gent chats"
    );
    ensure!(
        row.node_kind == Some(NodeKind::Native),
        "use gent node web move for hosted connectors"
    );
    let generation = row.registration_generation.context(
        "chat generation unavailable; check cluster administration and update the local daemon",
    )?;
    ensure!(
        expected.is_none_or(|n| n == generation),
        "chat changed; refresh Chats before moving"
    );
    let resume = options.resume.is_some();
    if !resume && progress.is_none() && io::stdin().is_terminal() {
        if options.destination.is_none() {
            options.destination = Some(prompt_path(&format!("New directory on {}", options.ssh))?);
        }
        if options.source_dir.is_none() && row.agent.provider != "quip" {
            options.source_dir = Some(prompt_path("Project directory on the source")?);
        }
    }
    ensure!(
        resume || options.destination.is_some(),
        "supply a destination directory"
    );
    let source = if resume {
        cfg.node.id.clone()
    } else {
        row.agent.node_id
    };
    let remote = if source != cfg.node.id {
        Some(
            options
                .source_ssh
                .take()
                .or(row.node_name)
                .context("supply --source-ssh")?,
        )
    } else {
        None
    };
    let route = Route {
        cluster: cfg.cluster.id,
        source,
        id: row.agent.id,
        generation,
        options,
    };
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || {
        let report = |s: &str| match &progress {
            Some(p) => p.report(s),
            None => eprintln!("{s}"),
        };
        if let Some(host) = remote {
            report("1 Checking the source node");
            let mut peer = Peer::connect(&host, &route.cluster, true)?;
            ensure!(
                peer.node == route.source,
                "SSH source does not host this chat"
            );
            send(&mut peer.output, &route)?;
            peer.done(&report)
        } else {
            run(&home, route, &report)
        }
    })
    .await?
}

fn run(home: &Path, route: Route, progress: &dyn Fn(&str)) -> Result<Value> {
    let cfg = config::load(home)?;
    ensure!(
        route.source == cfg.node.id && route.cluster == cfg.cluster.id,
        "source identity changed"
    );
    let options = route.options;
    progress("1 Checking SSH and Gent membership");
    let mut peer = Peer::connect(&options.ssh, &route.cluster, false)?;
    let nodes = tokio::runtime::Handle::current().block_on(crate::owner(home, OwnerOp::Nodes))?;
    ensure!(
        peer.node != route.source
            && nodes
                .as_array()
                .is_some_and(|nodes| nodes.iter().any(|n| n["id"] == peer.node)),
        "choose a different enrolled Gent node"
    );
    if let Some(transfer) = options.resume {
        let release = rpc(
            home,
            Migration::Recover {
                agent: route.id.clone(),
                transfer,
            },
        )?;
        let transfer = serde_json::from_value(release["step"]["transfer"].clone())?;
        ensure!(
            release["step"]["to"] == peer.node
                && release["snapshot"]["registration"]["id"] == route.id,
            "move belongs to another chat or destination"
        );
        send(&mut peer.output, &Start::Resume { transfer, release })?;
        return finish(home, &mut peer, progress, transfer);
    }
    let transfer = Uuid::new_v4();
    let snapshot = rpc(
        home,
        Migration::Inspect {
            agent: route.id.clone(),
            generation: route.generation,
        },
    )?;
    let source_dir = options
        .source_dir
        .map(|path| -> Result<_> {
            if let Ok(rest) = path.strip_prefix("~") {
                let home = std::env::var_os("HOME").context("source home is missing")?;
                Ok(PathBuf::from(home).join(rest))
            } else {
                Ok(path)
            }
        })
        .transpose()?;
    let runtime = tokio::runtime::Handle::current();
    let project = runtime.block_on(Project::discover(
        home,
        snapshot["snapshot"]["registration"]["provider"]
            .as_str()
            .context("missing provider")?,
        snapshot["binding_tag"]
            .as_str()
            .context("missing chat binding")?,
        source_dir,
    ))?;
    let tree = tree::Tree::scan(&project.root, &project.private)?;
    let count = project.association.sessions.len();
    send(
        &mut peer.output,
        &Start::Move {
            transfer,
            destination: options.destination.context("missing destination")?,
            snapshot: snapshot["snapshot"].clone(),
            association: project.association.clone(),
            dry_run: options.dry_run,
            bytes: tree.bytes,
        },
    )?;
    let Frame::Ready(digest) = peer.next(progress)? else {
        bail!("destination preflight failed")
    };
    ensure!(
        snapshot["digest"] == digest,
        "destination did not confirm registration snapshot"
    );
    if options.dry_run {
        return Ok(
            json!({"dry_run":true,"chat_id":route.id,"source_dir":project.root,"bytes":tree.bytes,"quip_sessions":count,"node_id":peer.node}),
        );
    }
    let exports = tempfile::tempdir()?;
    runtime.block_on(project.export(exports.path(), |i| {
        progress(&format!("2 Exporting Quip conversation {i} of {count}"))
    }))?;
    let archive = tree::Tree::scan(exports.path(), &[])?;
    progress("2 Copying project files");
    let mut percent = 0;
    tree.send(&mut peer.output, |done| {
        let next = done.saturating_mul(100) / tree.bytes.max(1);
        if next > percent {
            percent = next;
            progress(&format!("2 Copying project files · {percent}%"));
        }
    })?;
    send(&mut peer.output, &archive.bytes)?;
    archive.send(&mut peer.output, |_| {})?;
    let Frame::Staged = peer.next(progress)? else {
        bail!("destination did not confirm the copy")
    };
    tree.verify()?;
    runtime.block_on(project.verify())?;
    progress("4 Handing off registration and wake schedules");
    let recovery = format!(
        "On the original source run gent migrate {} {} --resume {transfer}",
        route.id, options.ssh
    );
    let release = rpc(
        home,
        Migration::Release {
            agent: route.id.clone(),
            destination: peer.node.clone(),
            transfer,
            digest,
        },
    )
    .with_context(|| {
        format!("Destination copy preserved. If the source released the registration, finish the handoff. {recovery}")
    })?;
    send(&mut peer.output, &release)
        .and_then(|()| finish(home, &mut peer, progress, transfer))
        .with_context(|| format!("Handoff unconfirmed. {recovery}"))
}

fn finish(home: &Path, peer: &mut Peer, progress: &dyn Fn(&str), transfer: Uuid) -> Result<Value> {
    let result = peer.done(progress)?;
    ensure!(
        result["transfer"] == transfer.to_string() && result["node_id"] == peer.node,
        "incorrect destination receipt"
    );
    rpc(home, Migration::Finish { transfer })?;
    Ok(result)
}

pub(crate) async fn helper(home: &Path, source: bool) -> Result<()> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let cfg = config::load(&home)?;
        let mut input = BufReader::new(io::stdin().lock());
        let mut out = BufWriter::new(io::stdout().lock());
        send(
            &mut out,
            &Frame::Hello {
                cluster: cfg.cluster.id,
                node: cfg.node.id,
            },
        )?;
        let result = if source {
            let route: Route = read(&mut input)?;
            let reporter = std::cell::RefCell::new(&mut out);
            run(&home, route, &|s| {
                let _ = send(*reporter.borrow_mut(), &Frame::Progress(s.to_owned()));
            })
        } else {
            receive::receive(&home, &mut input, &mut out)
        };
        let frame = match result {
            Ok(value) => Frame::Done(value),
            Err(e) => Frame::Error(format!("{e:#}")),
        };
        send(&mut out, &frame)
    })
    .await?
}

pub(crate) fn summary(result: &Value) -> String {
    if result["dry_run"] == true {
        return format!(
            "Ready to move {} bytes and {} Quip conversations. No changes made.",
            result["bytes"], result["quip_sessions"]
        );
    }
    let mut text = format!(
        "Moved chat {} to {}. Copied {} Quip conversations and moved {} wake schedules. Source files were kept.",
        result["chat_id"].as_str().unwrap_or_default(),
        crate::display::visible(result["directory"].as_str().unwrap_or_default()),
        result["quip_sessions"],
        result["jobs"]
    );
    if let Some(path) = result["binding"].as_str() {
        text.push_str(&format!(
            " Use gent mcp serve --binding {} on the destination.",
            crate::hooks::quote(&crate::display::visible(path))
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn accepts_ssh_targets_but_never_extra_ssh_arguments() {
        for host in ["builder", "sam@studio", "sam@192.0.2.1", "[::1]"] {
            assert!(validate_ssh(host).is_ok());
        }
        for host in [
            "",
            "-F",
            "x -o option",
            "a@b@c",
            "@x",
            "a@",
            "x;echo",
            "x\ny",
        ] {
            assert!(validate_ssh(host).is_err());
        }
    }

    #[test]
    fn both_spellings_support_a_prompt_or_an_explicit_path() {
        for name in ["migrate", "move"] {
            let cli =
                crate::Cli::try_parse_from(["gent", name, "chat", "host", "--resume"]).unwrap();
            let Some(crate::Command::Migrate(options)) = cli.command else {
                panic!()
            };
            assert_eq!(options.resume, Some(None));
            let cli = crate::Cli::try_parse_from(["gent", name, "chat", "host"]).unwrap();
            let Some(crate::Command::Migrate(options)) = cli.command else {
                panic!()
            };
            assert!(options.destination.is_none());
            let cli = crate::Cli::try_parse_from([
                "gent",
                name,
                "chat",
                "host",
                "project dir",
                "--dry-run",
            ])
            .unwrap();
            let Some(crate::Command::Migrate(options)) = cli.command else {
                panic!()
            };
            assert!(options.dry_run);
            assert_eq!(
                options.destination.as_deref(),
                Some(Path::new("project dir"))
            );
        }
    }
}
