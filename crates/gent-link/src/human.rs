//! Owner CLI and common local transport for Gent Inbox clients.
pub(crate) mod client;
mod mobile;
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use gent_protocol::{
    OwnerOp, directory,
    inbox::{Action, Alert, Enrollment, Tag},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};
use uuid::Uuid;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Serve the Inbox client on loopback. For remote access use a trusted HTTPS proxy.
    Serve {
        /// Private device key file. Created with owner-only access on first use.
        #[arg(long)]
        token_file: std::path::PathBuf,
        #[arg(long, default_value_t = 8267)]
        port: u16,
        /// Exact HTTPS origin of a trusted reverse proxy that preserves Host.
        #[arg(long)]
        origin: Option<String>,
    },
    /// Replace tags on one message without changing chat enrollment.
    Retag {
        message_id: String,
        #[arg(long)]
        tag: Vec<String>,
    },
    /// Newest messages first. Pass next to --after to continue.
    List {
        #[arg(long)]
        after: Option<i64>,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        pending: bool,
    },
    /// Show chat routing, tags and inbox hosts.
    Settings,
    /// Replace chat tags. Use --clear to stop new posts. Omitted prompt is preserved.
    Chat {
        chat: String,
        #[arg(long)]
        node: Option<String>,
        #[arg(long, required_unless_present = "clear")]
        tag: Vec<String>,
        #[arg(long, conflicts_with = "tag")]
        clear: bool,
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Edit a tag. Each alert setting accepts default, notify or quiet.
    Tag {
        name: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        questions: Option<String>,
        #[arg(long)]
        replies: Option<String>,
        #[arg(long)]
        updates: Option<String>,
    },
    /// Include all outstanding and new human questions until disabled.
    CatchAll {
        #[arg(value_parser=["on","off"])]
        state: String,
    },
    /// Mark one message read without answering it.
    Read { message_id: String },
    /// Send free text or an object of answers keyed by field ID.
    Reply {
        message_id: String,
        text: Option<String>,
        #[arg(long)]
        answers: Option<String>,
        #[arg(long, value_name = "FIELD=PATH")]
        file: Vec<String>,
    },
}

pub(crate) async fn call(home: &Path, action: Action) -> Result<Value> {
    crate::owner(
        home,
        OwnerOp::HumanInbox {
            action: Box::new(action),
        },
    )
    .await
}
pub(crate) async fn directory(home: &Path) -> Result<Vec<directory::Entry>> {
    Ok(serde_json::from_value(
        crate::owner(home, OwnerOp::Agents).await?,
    )?)
}
pub(crate) async fn run(home: &Path, command: Option<Command>, request_id: &str) -> Result<Value> {
    let action = match command.unwrap_or(Command::List {
        after: None,
        thread: None,
        tag: None,
        pending: false,
    }) {
        Command::List {
            after,
            thread,
            tag,
            pending,
        } => Action::List {
            after,
            thread,
            tag,
            pending,
        },
        Command::Serve {
            token_file,
            port,
            origin,
        } => return mobile::serve(home, token_file, port, origin).await,
        Command::Retag { message_id, tag } => Action::Retag {
            message_id,
            tags: tag,
        },
        Command::Settings => Action::Settings,
        Command::Read { message_id } => Action::Read { message_id },
        Command::CatchAll { state } => Action::CatchAll {
            enabled: state == "on",
        },
        Command::Chat {
            chat,
            node,
            tag,
            clear: _,
            prompt,
        } => {
            let chat = directory::resolve(directory(home).await?, &chat, node.as_deref(), None)
                .selected
                .context("select a unique active chat ID or specify --node")?
                .agent
                .id;
            let settings = call(home, Action::Settings).await?;
            let prompt = prompt.unwrap_or_else(|| {
                settings["chats"][&chat]["prompt"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            });
            Action::Chat {
                chat,
                enrollment: Enrollment { tags: tag, prompt },
            }
        }
        Command::Tag {
            name,
            description,
            questions,
            replies,
            updates,
        } => {
            let saved = call(home, Action::Settings).await?;
            let mut settings: Tag =
                serde_json::from_value(saved["tags"][&name].clone()).unwrap_or_default();
            if let Some(s) = description {
                settings.description = s;
            }
            for (arg, field) in [
                (questions, &mut settings.questions),
                (replies, &mut settings.replies),
                (updates, &mut settings.updates),
            ] {
                if let Some(s) = arg {
                    *field = serde_json::from_value::<Alert>(json!(s))
                        .context("use default, notify or quiet")?;
                }
            }
            Action::Tag { name, settings }
        }
        Command::Reply {
            message_id,
            text,
            answers,
            file,
        } => {
            ensure!(file.len() <= 4, "at most four files per reply");
            let answers = answers
                .map(|s| serde_json::from_str(&s))
                .transpose()?
                .unwrap_or_default();
            let mut files: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (index, arg) in file.into_iter().enumerate() {
                let (field, path) = arg.split_once('=').context("use --file FIELD=PATH")?;
                let path = Path::new(path);
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .context("invalid filename")?;
                let mut input = std::fs::File::open(path)?;
                ensure!(input.metadata()?.is_file(), "select a regular file");
                let mut bytes = Vec::new();
                use std::io::Read;
                input
                    .by_ref()
                    .take(gent_protocol::file_objects::MAX_FILE_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)?;
                let mut key = Uuid::parse_str(request_id)?.into_bytes();
                key[15] ^= index as u8 + 1;
                let id = import(home, Uuid::from_bytes(key), name, mime(name), &bytes).await?;
                files.entry(field.into()).or_default().push(id);
            }
            Action::Reply {
                message_id,
                request_id: request_id.into(),
                text: text.unwrap_or_default(),
                answers,
                files,
                attachments: vec![],
            }
        }
    };
    call(home, action).await
}

fn mime(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "json" => "application/json",
        "csv" => "text/csv",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

pub(crate) async fn import(
    home: &Path,
    key: Uuid,
    name: &str,
    media_type: &str,
    bytes: &[u8],
) -> Result<String> {
    ensure!(
        bytes.len() <= gent_protocol::file_objects::MAX_FILE_BYTES
            && !name.is_empty()
            && !name.contains(['/', '\\'])
            && !matches!(name, "." | ".."),
        "invalid filename or file exceeds 32 MiB"
    );
    let paths = call(home, Action::Paths).await?;
    let dir = Path::new(
        paths["import_directory"]
            .as_str()
            .context("no inbox import folder")?,
    );
    let dest = dir.join(name);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, bytes)?;
    use std::os::unix::fs::MetadataExt;
    let imported_file = tmp
        .persist_noclobber(&dest)
        .context("another file with this name is being imported")?;
    let imported = call(
        home,
        Action::Import {
            request_id: key.to_string(),
            name: name.into(),
            media_type: if media_type.is_empty() {
                mime(name)
            } else {
                media_type
            }
            .into(),
        },
    )
    .await;
    if let (Ok(a), Ok(b)) = (imported_file.metadata(), dest.symlink_metadata())
        && (a.dev(), a.ino()) == (b.dev(), b.ino())
    {
        let _ = std::fs::remove_file(&dest);
    }
    Ok(imported?["file"]["id"]
        .as_str()
        .context("file import unavailable")?
        .to_owned())
}
