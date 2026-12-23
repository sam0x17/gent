//! Presenter preferences share the dashboard profile boundary, but not the
//! gallery format. Older Gent versions can still edit order and visibility.
use crate::managed_file::{self, Snapshot};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};
use uuid::Uuid;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Preferences {
    appearance: Appearance,
    pins: BTreeSet<Uuid>,
    stack: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Edit {
    Appearance { value: Appearance },
    Pin { agent: Uuid, enabled: bool },
    Stack { enabled: bool },
}

pub(super) fn preferences(home: &Path, edit: Option<Edit>) -> Result<Value> {
    let cfg = crate::node_home::inspect(home)?;
    let file = super::dashboard::preferences::path(home, &cfg).with_extension("center.json");
    let _lock = if edit.is_some() {
        Some(managed_file::lock(&file.with_extension("lock"))?)
    } else {
        None
    };
    let snapshot = Snapshot::read(&file)?;
    snapshot.private()?;
    let mut state: Preferences = match &snapshot.text {
        Some(text) => serde_json::from_str(text).context("Invalid Control Center preferences")?,
        None => Preferences::default(),
    };
    if let Some(edit) = edit {
        match edit {
            Edit::Appearance { value } => state.appearance = value,
            Edit::Stack { enabled } => state.stack = enabled,
            Edit::Pin { agent, enabled } => {
                if enabled {
                    state.pins.insert(agent);
                    ensure!(
                        state.pins.len() <= 4096,
                        "Unpin a dashboard before adding another"
                    );
                } else {
                    state.pins.remove(&agent);
                }
            }
        }
        snapshot.write(&serde_json::to_string(&state)?)?;
    }
    Ok(serde_json::to_value(state)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn center_settings_are_private_independent_and_survive_restart() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("profile");
        gent_daemon::config::initialize(&home, "test")?;
        assert_eq!(preferences(&home, None)?["appearance"], "system");
        let agent = Uuid::new_v4();
        preferences(
            &home,
            Some(Edit::Pin {
                agent,
                enabled: true,
            }),
        )?;
        preferences(
            &home,
            Some(Edit::Appearance {
                value: Appearance::Dark,
            }),
        )?;
        preferences(&home, Some(Edit::Stack { enabled: true }))?;
        let saved = preferences(&home, None)?;
        assert_eq!(saved["pins"][0], agent.to_string());
        assert_eq!(saved["appearance"], "dark");
        assert_eq!(saved["stack"], true);
        let other = tmp.path().join("other");
        gent_daemon::config::initialize(&other, "test")?;
        assert_eq!(preferences(&other, None)?["pins"], serde_json::json!([]));
        let state = preferences(
            &home,
            Some(Edit::Pin {
                agent,
                enabled: false,
            }),
        )?;
        assert_eq!(state["pins"], serde_json::json!([]));
        Ok(())
    }
}
