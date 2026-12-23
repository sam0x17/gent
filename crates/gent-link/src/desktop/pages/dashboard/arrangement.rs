//! Profile-local presentation. Older clients strictly decode the layout file,
//! so grid edits use a sibling file under the same preference lock.
use super::{Row, preferences};
use crate::managed_file::{self, Snapshot};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

#[derive(Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
struct Cards {
    order: Vec<Uuid>,
    collapsed: BTreeSet<Uuid>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::desktop::pages) struct GridSize {
    columns: u8,
    rows: u8,
}

impl GridSize {
    pub(super) fn validate(self) -> Result<()> {
        ensure!(
            (1..=4).contains(&self.columns) && self.rows <= 4,
            "Dashboard grid requires 1–4 columns and 0–4 rows."
        );
        Ok(())
    }

    pub(super) fn add_to(self, frame: &mut serde_json::Value) {
        frame["grid_columns"] = self.columns.into();
        frame["grid_rows"] = self.rows.into();
    }
}

impl Default for GridSize {
    fn default() -> Self {
        Self {
            columns: 2,
            rows: 0,
        }
    }
}

#[derive(Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
struct Grid {
    size: GridSize,
    spans: BTreeMap<Uuid, u8>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Arrangement {
    cards: Cards,
    grid: Grid,
}

pub(super) enum Edit {
    Collapse { agent: Uuid, collapsed: bool },
    Move { agent: Uuid, before: Option<Uuid> },
    Grid(GridSize),
    Span { agent: Uuid, span: u8 },
}

fn read<T: serde::de::DeserializeOwned + Default>(file: &Path) -> Result<(Snapshot, T)> {
    let snapshot = Snapshot::read(file)?;
    snapshot.private()?;
    let state = match &snapshot.text {
        Some(text) => serde_json::from_str(text).context("Invalid dashboard card preferences")?,
        None => T::default(),
    };
    Ok((snapshot, state))
}

fn write<T: Serialize + Default + PartialEq>(snapshot: &Snapshot, state: &T) -> Result<()> {
    if state == &T::default() {
        snapshot.remove()
    } else {
        snapshot.write(&serde_json::to_string(state)?)
    }
}

impl Arrangement {
    fn read(file: &Path) -> Result<(Self, Snapshot, Snapshot)> {
        let (layout_file, cards) = read(&file.with_extension("layout.json"))?;
        let (grid_file, grid): (_, Grid) = read(&file.with_extension("grid.json"))?;
        grid.size.validate()?;
        ensure!(
            grid.spans.values().all(|n| (1..=4).contains(n)),
            "Invalid dashboard grid preferences"
        );
        Ok((Self { cards, grid }, layout_file, grid_file))
    }

    pub(super) fn load(file: &Path) -> Result<Self> {
        Ok(Self::read(file)?.0)
    }

    pub(super) fn grid_size(&self) -> GridSize {
        self.grid.size
    }

    // Keep absent publishers' slots. Append newly observed IDs in the same
    // case-insensitive chat order used by a gallery without a custom order.
    fn additions(&self, rows: &[Row]) -> Vec<Uuid> {
        let mut known: HashSet<_> = self.cards.order.iter().copied().collect();
        let mut new: Vec<_> = rows.iter().filter(|r| known.insert(r.agent)).collect();
        new.sort_by_cached_key(|r| r.chat.to_lowercase());
        new.into_iter().map(|r| r.agent).collect()
    }

    pub(super) fn for_rows(file: &Path, rows: &[Row]) -> Result<Self> {
        let state = Self::load(file)?;
        if state.cards.order.is_empty() || state.additions(rows).is_empty() {
            return Ok(state);
        }
        // A fresh read may race a move. Extend the latest order under the
        // same lock as user edits, without reinstating an older order.
        let _lock = managed_file::lock(&file.with_extension("lock"))?;
        let (mut state, layout_file, _) = Self::read(file)?;
        if !state.cards.order.is_empty() {
            state.cards.order.extend(state.additions(rows));
            write(&layout_file, &state.cards)?;
        }
        Ok(state)
    }

    pub(super) fn apply(&self, rows: &mut [Row]) {
        let ranks: HashMap<_, _> = self
            .cards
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
                "grid_span".into(),
                self.grid.spans.get(&row.agent).copied().unwrap_or(1).into(),
            );
            row.extra.insert(
                "collapsed".into(),
                self.cards.collapsed.contains(&row.agent).into(),
            );
        }
    }

    pub(super) fn edit(
        file: &Path,
        rows: &[Row],
        displayed_hidden: &preferences::Hidden,
        edit: Edit,
    ) -> Result<Self> {
        let _lock = managed_file::lock(&file.with_extension("lock"))?;
        let (_, hidden) = preferences::read(file)?;
        ensure!(
            hidden.keys().eq(displayed_hidden.keys()),
            "Dashboard visibility changed. Refresh the dashboard."
        );
        let visible = |id| !hidden.contains_key(&id) && rows.iter().any(|r| r.agent == id);
        let (mut state, layout_file, grid_file) = Self::read(file)?;
        let require_visible = |agent| -> Result<()> {
            ensure!(
                visible(agent),
                "Dashboard is no longer visible. Refresh the dashboard."
            );
            Ok(())
        };
        match edit {
            Edit::Grid(size) => {
                size.validate()?;
                state.grid.size = size;
                write(&grid_file, &state.grid)?;
            }
            Edit::Span { agent, span } => {
                require_visible(agent)?;
                ensure!(
                    (1..=4).contains(&span),
                    "Dashboard grid span must be 1 through 4."
                );
                if span == 1 {
                    state.grid.spans.remove(&agent);
                } else {
                    state.grid.spans.insert(agent, span);
                }
                write(&grid_file, &state.grid)?;
            }
            Edit::Collapse { agent, collapsed } => {
                require_visible(agent)?;
                if collapsed {
                    state.cards.collapsed.insert(agent);
                } else {
                    state.cards.collapsed.remove(&agent);
                }
                write(&layout_file, &state.cards)?;
            }
            Edit::Move { agent, before } => {
                require_visible(agent)?;
                if let Some(anchor) = before {
                    ensure!(
                        visible(anchor),
                        "Destination dashboard is no longer visible. Refresh the dashboard."
                    );
                    if anchor == agent {
                        return Ok(state);
                    }
                }
                state.cards.order.extend(state.additions(rows));
                state.cards.order.retain(|id| *id != agent);
                let index = before
                    .and_then(|anchor| state.cards.order.iter().position(|id| *id == anchor))
                    .unwrap_or(state.cards.order.len());
                state.cards.order.insert(index, agent);
                write(&layout_file, &state.cards)?;
            }
        }
        Ok(state)
    }
}
