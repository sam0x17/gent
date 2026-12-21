//! Local choice for two machines sharing an enrollment. This state never
//! changes the signed directory or the rights of any other node.
use crate::config;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const FILE: &str = "network-choice.json";
const LOCK: &str = "network-choice.lock";

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Pending,
    Passive,
    Activating,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Choice {
    pub mode: Mode,
    pub prompt: Uuid,
    pub name: String,
    node: String,
    cluster: String,
    other: Uuid,
    at: u64,
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

pub fn current(home: &Path) -> Result<Option<Choice>> {
    use std::os::unix::fs::MetadataExt;
    let path = home.join(FILE);
    let meta = match fs::symlink_metadata(&path) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        meta.is_file() && meta.mode() & 0o077 == 0 && meta.len() < 4096,
        "invalid private network choice"
    );
    let mut choice: Choice = serde_json::from_slice(&fs::read(path)?)?;
    let cfg = config::load_for_runtime(home)?;
    if cfg.node.id != choice.node || cfg.cluster.id != choice.cluster {
        return Ok(None);
    }
    choice.name = cfg.node.name;
    if choice.mode == Mode::Activating
        && !(choice.at..=choice.at.saturating_add(60)).contains(&now()?)
    {
        choice.mode = Mode::Passive;
    }
    Ok(Some(choice))
}

pub fn paused(home: &Path) -> Result<Option<Choice>> {
    Ok(current(home)?.filter(|c| c.mode != Mode::Activating))
}

pub fn answer(home: &Path, prompt: Uuid, text: &str) -> Result<bool> {
    let yes = match text.trim() {
        "yes" => true,
        "no" => false,
        _ => anyhow::bail!("Type yes or no in full."),
    };
    let _lock = config::state_lock(home, LOCK)?;
    let Some(mut choice) = paused(home)?.filter(|c| c.prompt == prompt) else {
        anyhow::bail!("The active machine choice has changed. Check Gent again.");
    };
    choice.mode = if yes { Mode::Activating } else { Mode::Passive };
    choice.at = now()?;
    choice.prompt = Uuid::new_v4();
    config::write_private(&home.join(FILE), &serde_json::to_vec(&choice)?)?;
    Ok(yes)
}

pub(crate) fn pause(home: &Path, other: Uuid, selected_elsewhere: bool) -> Result<()> {
    let _lock = config::state_lock(home, LOCK)?;
    let cfg = config::load_for_runtime(home)?;
    let choice = Choice {
        mode: if selected_elsewhere {
            Mode::Passive
        } else {
            Mode::Pending
        },
        node: cfg.node.id,
        cluster: cfg.cluster.id,
        name: cfg.node.name,
        prompt: Uuid::new_v4(),
        other,
        at: now()?,
    };
    config::write_private(&home.join(FILE), &serde_json::to_vec(&choice)?)?;
    Ok(())
}

// Consume an explicit decision once. Only the relay can match it against
// the same still-live socket. Never send the choice on a hint-only request.
pub(crate) fn take_selection(home: &Path) -> Result<Option<Uuid>> {
    if current(home)?.is_none() {
        return Ok(None);
    }
    let _lock = config::state_lock(home, LOCK)?;
    let Some(c) = current(home)? else {
        return Ok(None);
    };
    ensure!(c.mode == Mode::Activating, "this machine is passive");
    fs::remove_file(home.join(FILE))?;
    Ok(Some(c.other))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decisions_are_exact_private_scoped_and_single_use() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("node");
        config::initialize(&home, "machine")?;
        let active = Uuid::new_v4();
        pause(&home, active, false)?;
        let pending = paused(&home)?.unwrap();
        assert_eq!(pending.mode, Mode::Pending);
        for input in ["", "y", "n", "Yes", "true", "yes please"] {
            assert!(answer(&home, pending.prompt, input).is_err());
        }
        assert!(!answer(&home, pending.prompt, "no\n")?);
        assert!(answer(&home, pending.prompt, "yes").is_err());
        assert!(take_selection(&home).is_err());
        let later = paused(&home)?.unwrap();
        assert_eq!(later.mode, Mode::Passive);
        assert!(answer(&home, later.prompt, "yes")?);
        assert_eq!(take_selection(&home)?, Some(active));
        assert_eq!(take_selection(&home)?, None);
        pause(&home, active, true)?;
        let mut saved = paused(&home)?.unwrap();
        assert_eq!(saved.mode, Mode::Passive);
        saved.mode = Mode::Activating;
        saved.at = 0;
        config::write_private(&home.join(FILE), &serde_json::to_vec(&saved)?)?;
        assert_eq!(paused(&home)?.unwrap().mode, Mode::Passive);
        saved.node = Uuid::new_v4().to_string();
        config::write_private(&home.join(FILE), &serde_json::to_vec(&saved)?)?;
        assert!(current(&home)?.is_none());
        Ok(())
    }
}
