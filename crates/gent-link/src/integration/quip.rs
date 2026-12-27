//! Quip starts one Gent MCP process per chat. The host stamps that process's
//! session and daemon directories before the first tool call.
mod delivery;
mod pending;
pub(crate) use pending::maintain;

use super::{Host, config, digest, install, scope_path, wake};
use crate::mcp::binding;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub(super) state: PathBuf,
    pub(super) config: PathBuf,
}

impl Profile {
    pub(super) fn key(&self, session: &str) -> Result<String> {
        ensure!(wake::valid_thread(session), "invalid Quip session ID");
        Ok(digest(&json!(["gent-quip-binding-v1", self, session])))
    }

    fn directory(path: &Path) -> Result<PathBuf> {
        ensure!(
            path.is_absolute(),
            "Quip daemon directories must be absolute"
        );
        let path = fs::canonicalize(path)?;
        let metadata = fs::metadata(&path)?;
        ensure!(
            metadata.is_dir() && crate::managed_file::owned_not_world_writable(&metadata),
            "invalid Quip daemon directory"
        );
        ensure!(
            path.to_str()
                .is_some_and(|s| !s.chars().any(char::is_control)),
            "invalid Quip daemon path"
        );
        Ok(path)
    }

    fn verify(&self) -> Result<()> {
        ensure!(
            Self::directory(&self.state)? == self.state
                && Self::directory(&self.config)? == self.config,
            "Quip daemon directories changed"
        );
        Ok(())
    }
}

pub(super) fn enabled(home: &Path, profile: &Profile) -> Result<bool> {
    profile.verify()?;
    install::quip_installed(home, &profile.config)
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Chat {
    pub(super) profile: Profile,
    pub(super) session: String,
}

impl Chat {
    pub(super) fn from_host() -> Result<Self> {
        ensure!(
            std::env::var("QUIP_MCP_SCOPE").as_deref() == Ok("chat"),
            "Quip must supply a per-chat MCP connection; update Quip and enable the Gent integration"
        );
        let directory = |key: &str| {
            let value =
                std::env::var_os(key).with_context(|| format!("Quip did not supply {key}"))?;
            Profile::directory(Path::new(&value))
        };
        let chat = Self {
            profile: Profile {
                state: directory("QUIP_HOME")?,
                config: directory("QUIP_CONFIG_HOME")?,
            },
            session: std::env::var("QUIP_SESSION_ID")
                .context("Quip did not supply a session ID")?,
        };
        chat.key()?;
        Ok(chat)
    }

    pub(super) fn key(&self) -> Result<String> {
        self.profile.key(&self.session)
    }
}

pub(super) fn tag(credential: &str) -> String {
    gent_daemon::store::wake_binding_tag(&format!("{:x}", Sha256::digest(credential.as_bytes())))
}

/// Store only host attribution in the lookup hint. The daemon must prove the
/// recipient owns the independently stored credential before submitting input.
pub(super) fn remember(
    folder: &Path,
    profile: &Profile,
    session: &str,
    credential: &str,
) -> Result<()> {
    profile.verify()?;
    let chat = Chat {
        profile: profile.clone(),
        session: session.to_owned(),
    };
    chat.key()?;
    let path = folder.join(format!("{}.quip.json", tag(credential)));
    let saved = wake::snapshot(&path)?;
    if let Some(text) = &saved.text {
        ensure!(
            serde_json::from_str::<Chat>(text)? == chat,
            "Quip chat binding changed"
        );
        return saved.verify();
    }
    let text = serde_json::to_string(&chat)?;
    ensure!(text.len() < 4096, "Quip chat binding too large");
    saved.write(&text)
}

pub(super) fn folder(home: &Path, cfg: &config::Config) -> PathBuf {
    scope_path(home, cfg, Host::Quip)
}

pub(super) struct Destination {
    pub(super) chat: Chat,
    credential: String,
}

impl Destination {
    pub(super) fn load(
        folder: &Path,
        expected_tag: &str,
        cfg: &config::Config,
    ) -> Result<Option<Self>> {
        ensure!(
            expected_tag.len() == 64 && expected_tag.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid wake binding tag"
        );
        let saved = wake::snapshot(&folder.join(format!("{expected_tag}.quip.json")))?;
        let Some(text) = &saved.text else {
            return Ok(None);
        };
        let chat: Chat = serde_json::from_str(text)?;
        let path = folder.join(format!("{}.key", chat.key()?));
        let key = wake::snapshot(&path)?;
        let credential = key.text.as_deref().context("missing Quip binding")?.trim();
        ensure!(
            credential.len() == 64 && tag(credential) == expected_tag,
            "Quip binding changed"
        );
        crate::agent_recovery::ensure_ready(&path, cfg)?;
        binding::verify_existing_scope(&path, cfg, credential)?;
        key.verify()?;
        saved.verify()?;
        Ok(Some(Self {
            chat,
            credential: credential.to_owned(),
        }))
    }

    pub(super) async fn dispatch(self, home: &Path) -> Result<()> {
        delivery::dispatch(
            home,
            &self.chat.profile,
            &self.chat.session,
            &self.credential,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_hint_cannot_redirect_a_session_to_a_different_profile_or_key() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let node = tmp.path().join("node");
        let cfg = config::initialize(&node, "quip")?;
        let folder = super::super::scope(&node, Host::Quip)?;
        let first = tmp.path().join("first");
        let second = tmp.path().join("second");
        fs::create_dir(&first)?;
        fs::create_dir(&second)?;
        let profile = Profile {
            config: first.clone(),
            state: first,
        };
        let other = Profile {
            config: second.clone(),
            state: second,
        };
        let session = uuid::Uuid::new_v4().to_string();
        let first_key = profile.key(&session)?;
        assert_ne!(first_key, other.key(&session)?);
        assert_ne!(first_key, profile.key(&uuid::Uuid::new_v4().to_string())?);
        assert!(profile.key("../another-chat").is_err());

        let key_path = folder.join(format!("{first_key}.key"));
        let opened = binding::open(&key_path, &cfg, true)?;
        let tag = tag(&opened.credential);
        remember(&folder, &profile, &session, &opened.credential)?;
        assert!(remember(&folder, &other, &session, &opened.credential).is_err());
        drop(opened);
        let live = Destination::load(&folder, &tag, &cfg)?.expect("registered host");
        assert_eq!(live.chat.session, session);
        assert!(live.chat.profile == profile);
        assert!(Destination::load(&folder, "../../other", &cfg).is_err());
        assert!(Destination::load(&folder, &"0".repeat(64), &cfg)?.is_none());

        let path = folder.join(format!("{tag}.quip.json"));
        let change = wake::snapshot(&path)?;
        change.write(&serde_json::to_string(&Chat {
            profile: other,
            session,
        })?)?;
        assert!(Destination::load(&folder, &tag, &cfg).is_err());
        Ok(())
    }
}
