//! Bounded, path-free API shared by the desktop and paired web client.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use gent_protocol::secret_handoff::EntryAction;
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::Mutex;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Envelope {
    Human { ticket: Uuid, request: Request },
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Directory,
    SecretView {
        id: Uuid,
        public_key: String,
    },
    SecretReview {
        id: Uuid,
        #[serde(default)]
        pipe: bool,
    },
    SecretSubmit {
        id: Uuid,
        binding: String,
        armor: String,
    },
    DesktopCursor {
        inbox: String,
        through: Option<u64>,
    },
    Previews {
        enabled: Option<bool>,
    },
    Notice {
        message_id: Uuid,
        title: String,
        body: String,
    },
    Action(Action),
    Chunk {
        upload: Uuid,
        name: String,
        mime: String,
        offset: usize,
        size: usize,
        data: String,
    },
}

impl Request {
    // Slow history and notification reads must not consume the last slots
    // available to an interactive write. Keep the combined pool bounded.
    pub(crate) fn has_capacity(&self, running: usize) -> bool {
        running < 12
            || (running < 16
                && matches!(
                    self,
                    Self::Action(
                        Action::Handle { .. }
                            | Action::React { .. }
                            | Action::Reply { .. }
                            | Action::Direct { .. }
                            | Action::Send { .. }
                            | Action::DeleteMessages { .. }
                            | Action::Unread { .. }
                            | Action::Retag { .. }
                    ) | Self::SecretSubmit { .. }
                ))
    }
}

struct Upload {
    id: Uuid,
    name: String,
    mime: String,
    size: usize,
    bytes: Vec<u8>,
}

#[derive(Clone)]
pub(crate) struct Client {
    home: PathBuf,
    upload: Arc<Mutex<Option<Upload>>>,
}
impl Client {
    pub(crate) fn new(home: &Path) -> Self {
        Self {
            home: home.into(),
            upload: Default::default(),
        }
    }
    pub(crate) async fn respond(&self, ticket: Uuid, request: Request) -> Value {
        let reply = match request {
            Request::Action(Action::Profile) => profile(&self.home).await,
            Request::Action(action @ Action::SetProfile { .. }) => call(&self.home, action).await,
            Request::DesktopCursor { inbox, through } => {
                desktop_cursor(&self.home, &inbox, through)
            }
            Request::Previews { enabled } => previews(&self.home, enabled).map(Value::Bool),
            Request::SecretView { id, public_key } => {
                self.private_entry(EntryAction::View {
                    id: id.to_string(),
                    public_key,
                })
                .await
            }
            Request::SecretReview { id, pipe } => {
                self.private_entry(EntryAction::Review {
                    id: id.to_string(),
                    pipe,
                })
                .await
            }
            Request::SecretSubmit { id, binding, armor } => {
                self.private_entry(EntryAction::Submit {
                    id: id.to_string(),
                    binding,
                    armor,
                })
                .await
            }
            _ => self.run(request).await,
        };
        match reply {
            Ok(result) => json!({"page":"inbox","ticket":ticket,"result":result}),
            Err(error) => json!({"page":"inbox","ticket":ticket,"error":error.to_string()}),
        }
    }
    async fn private_entry(&self, action: EntryAction) -> Result<Value> {
        crate::owner(
            &self.home,
            OwnerOp::SecretEntry {
                action: Box::new(action),
            },
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!("Private request unavailable. Refresh Inbox and check its status.")
        })
    }
    pub(super) async fn run(&self, request: Request) -> Result<Value> {
        match request {
            Request::SecretView { .. }
            | Request::SecretReview { .. }
            | Request::SecretSubmit { .. } => {
                anyhow::bail!("private entry requires Gent Desktop")
            }
            Request::DesktopCursor { .. } | Request::Notice { .. } | Request::Previews { .. } => {
                anyhow::bail!("native alerts unavailable")
            }
            Request::Directory => {
                call(&self.home, Action::Revision).await?;
                let chats=directory(&self.home).await?.into_iter()
                    .filter(|e|!e.retired&&!e.agent.revoked&&!gent_protocol::directory::service_provider(&e.agent.provider))
                    .map(|e|json!({"id":e.agent.id,"name":e.agent.name,"node":e.node_name,"provider":e.agent.provider,
                        "icon":e.appearance.icon,"color":e.appearance.color})).collect::<Vec<_>>();
                Ok(json!(chats))
            }
            Request::Action(
                Action::Paths | Action::Import { .. } | Action::Profile | Action::SetProfile { .. },
            ) => {
                anyhow::bail!("unsupported inbox request")
            }
            Request::Action(a) => call(&self.home, a).await,
            Request::Chunk {
                upload,
                name,
                mime,
                offset,
                size,
                data,
            } => {
                ensure!(
                    size <= gent_protocol::file_objects::MAX_FILE_BYTES
                        && data.len() <= 360_000
                        && name.len() <= 255
                        && mime.len() <= 128,
                    "file or chunk is too large"
                );
                let bytes = STANDARD.decode(data)?;
                ensure!(
                    offset <= size
                        && bytes.len() <= size - offset
                        && (!bytes.is_empty() || size == 0),
                    "invalid chunk size"
                );
                let mut guard = self.upload.lock().await;
                if offset == 0 {
                    *guard = Some(Upload {
                        id: upload,
                        name: name.clone(),
                        mime: mime.clone(),
                        size,
                        bytes: vec![],
                    });
                }
                let current = guard.as_mut().context("restart upload")?;
                ensure!(
                    current.id == upload
                        && current.size == size
                        && current.name == name
                        && current.mime == mime
                        && current.bytes.len() == offset,
                    "upload interrupted, retry"
                );
                current.bytes.extend(bytes);
                if current.bytes.len() != size {
                    return Ok(json!({"offset":current.bytes.len()}));
                }
                let file = guard.take().unwrap();
                drop(guard);
                let id = import(&self.home, upload, &name, &mime, &file.bytes).await?;
                Ok(json!({"id":id}))
            }
        }
    }
}

// This preference belongs to the local profile, never the paired browser.
pub(crate) fn previews(home: &Path, enabled: Option<bool>) -> Result<bool> {
    let path = home.join("desktop-inbox-previews.json");
    let file = crate::managed_file::Snapshot::read(&path)?;
    file.private()?;
    if let Some(value) = enabled {
        file.write(if value { "true" } else { "false" })?;
        return Ok(value);
    }
    Ok(file
        .text
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or(true))
}

// Gent Desktop uses a private webview. Persist only the local high-water
// mark, separately from replicated read receipts and the paired phone.
fn desktop_cursor(home: &Path, inbox: &str, through: Option<u64>) -> Result<Value> {
    use crate::managed_file::{self, Snapshot};
    use sha2::{Digest, Sha256};
    ensure!(!inbox.is_empty() && inbox.len() <= 256, "invalid scope");
    let digest = Sha256::digest(inbox.as_bytes());
    let path = home.join(format!("desktop-inbox-{digest:x}.json"));
    let _lock = managed_file::lock(&path.with_extension("lock"))?;
    let snap = Snapshot::read(&path)?;
    snap.private()?;
    let cursor: u64 = snap
        .text
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    if let Some(next) = through.filter(|next| *next > cursor) {
        snap.write(&next.to_string())?;
    }
    Ok(json!({"previous":cursor}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_requests_leave_room_for_triage() {
        let history = Request::Action(Action::Overview);
        let triage = Request::Action(Action::Handle {
            message_id: Uuid::new_v4().to_string(),
            handled: true,
        });
        assert!(history.has_capacity(11));
        assert!(!history.has_capacity(12));
        assert!(triage.has_capacity(12));
        assert!(triage.has_capacity(15));
        assert!(!triage.has_capacity(16));
    }

    #[tokio::test]
    async fn web_client_cannot_review_or_submit_private_answers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paired = Client::new(dir.path());
        let id = Uuid::new_v4();
        for request in [
            Request::SecretView {
                id,
                public_key: String::new(),
            },
            Request::SecretReview { id, pipe: false },
            Request::SecretReview { id, pipe: true },
            Request::SecretSubmit {
                id,
                binding: "test".into(),
                armor: "test".into(),
            },
        ] {
            assert_eq!(
                paired.run(request).await.unwrap_err().to_string(),
                "private entry requires Gent Desktop"
            );
        }
        assert!(
            serde_json::from_value::<Request>(json!({"secret_submit":{"id":id,"value":"test"}}))
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn desktop_alert_position_survives_reopen_without_muting_other_devices() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let first = Client::new(dir.path());
        let advance = || Request::DesktopCursor {
            inbox: "a".into(),
            through: Some(42),
        };
        let ticket = Uuid::new_v4();
        assert_eq!(
            first.respond(ticket, advance()).await["result"]["previous"],
            0
        );
        drop(first);
        let reopened = Client::new(dir.path());
        assert_eq!(
            reopened.respond(ticket, advance()).await["result"]["previous"],
            42
        );
        assert!(reopened.run(advance()).await.is_err());
        assert_eq!(desktop_cursor(dir.path(), "a", Some(18))?["previous"], 42);
        assert_eq!(desktop_cursor(dir.path(), "a", None)?["previous"], 42);
        assert_eq!(desktop_cursor(dir.path(), "b", None)?["previous"], 0);
        Ok(())
    }

    #[tokio::test]
    async fn preview_choice_is_local_and_survives_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let client = Client::new(dir.path());
        assert!(previews(dir.path(), None)?);
        let disable = || Request::Previews {
            enabled: Some(false),
        };
        assert!(client.run(disable()).await.is_err());
        assert_eq!(
            client.respond(Uuid::new_v4(), disable()).await["result"],
            false
        );
        assert!(!previews(dir.path(), None)?);
        assert!(previews(dir.path(), Some(true))?);
        Ok(())
    }

    #[tokio::test]
    async fn untrusted_clients_cannot_import_paths_or_mix_chunks() {
        let client = Client::new(Path::new("/nonexistent"));
        assert!(client.run(Request::Action(Action::Paths)).await.is_err());
        assert_eq!(
            client
                .run(Request::Action(Action::Profile))
                .await
                .unwrap_err()
                .to_string(),
            "unsupported inbox request"
        );
        assert!(
            client
                .run(Request::Action(Action::Import {
                    request_id: "".into(),
                    name: "secret".into(),
                    media_type: "".into()
                }))
                .await
                .is_err()
        );
        let part = |offset| Request::Chunk {
            upload: Uuid::now_v7(),
            name: "image.png".into(),
            mime: "image/png".into(),
            offset,
            size: 2,
            data: "AQ==".into(),
        };
        assert_eq!(client.run(part(0)).await.unwrap()["offset"], 1);
        assert!(client.run(part(1)).await.is_err());
    }
}
