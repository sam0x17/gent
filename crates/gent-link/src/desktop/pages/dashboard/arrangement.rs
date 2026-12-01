//! Local card order and collapsed publishers. The separate file lets older
//! Desktop versions keep reading and editing this profile's hidden labels.
use super::{Row, preferences};
use crate::managed_file::{self, Snapshot};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

#[derive(Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Arrangement {
    order: Vec<Uuid>,
    collapsed: BTreeSet<Uuid>,
}

pub(super) enum Edit {
    Collapse(bool),
    Move { before: Option<Uuid> },
}

impl Arrangement {
    fn read(file: &Path) -> Result<(Snapshot, Self)> {
        let snapshot = Snapshot::read(&file.with_extension("layout.json"))?;
        snapshot.private()?;
        let state = match &snapshot.text {
            Some(text) => {
                serde_json::from_str(text).context("Invalid dashboard card preferences")?
            }
            None => Self::default(),
        };
        Ok((snapshot, state))
    }

    fn write(&self, snapshot: &Snapshot) -> Result<()> {
        if self.order.is_empty() && self.collapsed.is_empty() {
            snapshot.remove()
        } else {
            snapshot.write(&serde_json::to_string(self)?)
        }
    }

    pub(super) fn load(file: &Path) -> Result<Self> {
        Ok(Self::read(file)?.1)
    }

    // Keep absent publishers' slots. Append newly observed IDs in the same
    // case-insensitive chat order used by a gallery without a custom order.
    fn additions(&self, rows: &[Row]) -> Vec<Uuid> {
        let mut known: HashSet<_> = self.order.iter().copied().collect();
        let mut new: Vec<_> = rows.iter().filter(|r| known.insert(r.agent)).collect();
        new.sort_by_cached_key(|r| r.chat.to_lowercase());
        new.into_iter().map(|r| r.agent).collect()
    }

    pub(super) fn for_rows(file: &Path, rows: &[Row]) -> Result<Self> {
        let state = Self::load(file)?;
        if state.order.is_empty() || state.additions(rows).is_empty() {
            return Ok(state);
        }
        // A fresh read may race a move. Extend the latest order under the
        // same lock as user edits, without reinstating an older order.
        let _lock = managed_file::lock(&file.with_extension("lock"))?;
        let (snapshot, mut state) = Self::read(file)?;
        if !state.order.is_empty() {
            state.order.extend(state.additions(rows));
            state.write(&snapshot)?;
        }
        Ok(state)
    }

    pub(super) fn apply(&self, rows: &mut [Row]) {
        let ranks: HashMap<_, _> = self
            .order
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        rows.sort_by_cached_key(|row| {
            (
                ranks.get(&row.agent).copied().unwrap_or(usize::MAX),
                row.chat.to_lowercase(),
            )
        });
        for row in rows {
            row.extra.insert(
                "collapsed".into(),
                self.collapsed.contains(&row.agent).into(),
            );
        }
    }

    pub(super) fn edit(
        file: &Path,
        rows: &[Row],
        displayed_hidden: &preferences::Hidden,
        agent: Uuid,
        edit: Edit,
    ) -> Result<Self> {
        let _lock = managed_file::lock(&file.with_extension("lock"))?;
        let (_, hidden) = preferences::read(file)?;
        ensure!(
            hidden.keys().eq(displayed_hidden.keys()),
            "Dashboard visibility changed. Refresh the dashboard."
        );
        let visible = |id| !hidden.contains_key(&id) && rows.iter().any(|r| r.agent == id);
        ensure!(
            visible(agent),
            "Dashboard is no longer visible. Refresh the dashboard."
        );
        let (snapshot, mut state) = Self::read(file)?;
        match edit {
            Edit::Collapse(true) => {
                state.collapsed.insert(agent);
            }
            Edit::Collapse(false) => {
                state.collapsed.remove(&agent);
            }
            Edit::Move { before } => {
                if let Some(anchor) = before {
                    ensure!(
                        visible(anchor),
                        "Destination dashboard is no longer visible. Refresh the dashboard."
                    );
                    if anchor == agent {
                        return Ok(state);
                    }
                }
                state.order.extend(state.additions(rows));
                state.order.retain(|id| *id != agent);
                let index = before
                    .and_then(|anchor| state.order.iter().position(|id| *id == anchor))
                    .unwrap_or(state.order.len());
                state.order.insert(index, agent);
            }
        }
        state.write(&snapshot)?;
        Ok(state)
    }
}
