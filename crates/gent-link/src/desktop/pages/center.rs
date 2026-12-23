//! Presenter preferences share the dashboard profile boundary, but not the
//! gallery format. Older Gent versions can still edit order and visibility.
use super::dashboard::views;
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
#[serde(rename_all = "snake_case")]
pub(super) enum Panel {
    Sidebar,
    Dock,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Widths {
    sidebar: Option<u16>,
    dock: Option<u16>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Edit {
    Appearance {
        value: Appearance,
    },
    Pin {
        agent: Uuid,
        enabled: bool,
    },
    Stack {
        enabled: bool,
    },
    Grids {
        scope: String,
        grids: Vec<views::Grid>,
    },
    Resize {
        panel: Panel,
        width: Option<u16>,
    },
}

// Keep the original, strictly decoded center file usable on earlier clients.
// Both files share the same profile and writer lock.
fn widths(file: &Path, edit: Option<(Panel, Option<u16>)>) -> Result<Widths> {
    let snapshot = Snapshot::read(&file.with_extension("widths.json"))?;
    snapshot.private()?;
    let mut widths: Widths = match &snapshot.text {
        Some(text) => serde_json::from_str(text).context("Invalid panel widths")?,
        None => Widths::default(),
    };
    if let Some((panel, width)) = &edit {
        match panel {
            Panel::Sidebar => widths.sidebar = *width,
            Panel::Dock => widths.dock = *width,
        }
    }
    ensure!(
        widths.sidebar.is_none_or(|w| (176..=480).contains(&w))
            && widths.dock.is_none_or(|w| (268..=640).contains(&w)),
        "Invalid panel width"
    );
    if edit.is_some() {
        snapshot.write(&serde_json::to_string(&widths)?)?;
    }
    Ok(widths)
}

pub(super) fn preferences(home: &Path, edit: Option<Edit>) -> Result<Value> {
    let cfg = crate::node_home::inspect(home)?;
    let profile = super::dashboard::preferences::path(home, &cfg);
    let scope = profile
        .file_stem()
        .and_then(|s| s.to_str())
        .context("Invalid dashboard profile")?;
    let file = profile.with_extension("center.json");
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
    match edit {
        None => {
            let mut response = serde_json::to_value(state)?;
            response["grid_scope"] = scope.into();
            response["grids"] = serde_json::to_value(views::read(&profile)?)?;
            response["widths"] = serde_json::to_value(widths(&file, None)?)?;
            return Ok(response);
        }
        Some(Edit::Appearance { value }) => state.appearance = value,
        Some(Edit::Stack { enabled }) => state.stack = enabled,
        Some(Edit::Pin { agent, enabled }) => {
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
        Some(Edit::Grids {
            scope: expected,
            grids,
        }) => {
            ensure!(
                expected == scope,
                "Dashboard profile changed. Reopen Desktop."
            );
            views::write(&profile, &grids)?;
            return Ok(serde_json::json!({"grids_saved": true}));
        }
        Some(Edit::Resize { panel, width }) => {
            widths(&file, Some((panel, width)))?;
            return Ok(serde_json::json!({"resized": true}));
        }
    }
    snapshot.write(&serde_json::to_string(&state)?)?;
    Ok(serde_json::to_value(state)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_widths_are_local_bounded_and_reset_independently() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("profile");
        let other = tmp.path().join("other");
        gent_daemon::config::initialize(&home, "test")?;
        gent_daemon::config::initialize(&other, "test")?;
        let resize = |panel, width| preferences(&home, Some(Edit::Resize { panel, width }));
        preferences(&home, Some(Edit::Stack { enabled: true }))?;
        resize(Panel::Sidebar, Some(330))?;
        resize(Panel::Dock, Some(500))?;
        assert!(resize(Panel::Sidebar, Some(175)).is_err());
        assert!(resize(Panel::Dock, Some(641)).is_err());
        assert_eq!(
            preferences(&home, None)?["widths"],
            serde_json::json!({"sidebar":330,"dock":500})
        );
        assert!(preferences(&other, None)?["widths"]["sidebar"].is_null());
        resize(Panel::Sidebar, None)?;
        let saved = preferences(&home, None)?;
        assert_eq!(
            saved["widths"],
            serde_json::json!({"sidebar":null,"dock":500})
        );
        assert_eq!(saved["stack"], true);
        Ok(())
    }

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
