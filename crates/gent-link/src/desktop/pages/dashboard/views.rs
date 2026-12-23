//! Named grids belong to the local profile. Only the ordered publisher IDs
//! and their presentation settings are stored, never published documents.
use super::{GridSize, Row};
use crate::managed_file::{self, Snapshot};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(in crate::desktop::pages) struct Grid {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) agents: Vec<Uuid>,
    pub(super) size: GridSize,
    spans: BTreeMap<Uuid, u8>,
}

impl Grid {
    pub(super) fn select(&self, rows: &mut Vec<Row>) {
        let positions: BTreeMap<_, _> = self
            .agents
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        rows.retain(|row| positions.contains_key(&row.agent));
        rows.sort_by_key(|row| positions[&row.agent]);
        for row in rows {
            row.extra.insert(
                "grid_span".into(),
                self.spans.get(&row.agent).copied().unwrap_or(1).into(),
            );
        }
    }
}

fn validate(grids: &[Grid]) -> Result<()> {
    ensure!(grids.len() <= 64, "A profile can have up to 64 grids.");
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for grid in grids {
        ensure!(!grid.id.is_nil() && ids.insert(grid.id), "Invalid grid ID.");
        ensure!(
            !grid.name.is_empty()
                && grid.name.trim() == grid.name
                && grid.name.chars().count() <= 48
                && !grid.name.chars().any(char::is_control)
                && names.insert(grid.name.to_lowercase()),
            "Choose a unique grid name of up to 48 characters."
        );
        grid.size.validate()?;
        let mut agents = BTreeSet::new();
        ensure!(
            grid.agents.len() <= 128
                && grid
                    .agents
                    .iter()
                    .all(|id| !id.is_nil() && agents.insert(*id)),
            "A grid can contain up to 128 different dashboards."
        );
        ensure!(
            grid.spans
                .iter()
                .all(|(id, n)| agents.contains(id) && (1..=4).contains(n)),
            "Invalid dashboard width."
        );
    }
    Ok(())
}

pub(in crate::desktop::pages) fn read(file: &Path) -> Result<Vec<Grid>> {
    let snap = Snapshot::read(&file.with_extension("views.json"))?;
    snap.private()?;
    let Some(text) = snap.text else {
        return Ok(Vec::new());
    };
    let grids: Vec<Grid> =
        serde_json::from_str(&text).context("Invalid dashboard grid settings")?;
    validate(&grids)?;
    Ok(grids)
}

pub(in crate::desktop::pages) fn write(file: &Path, grids: &[Grid]) -> Result<()> {
    validate(grids)?;
    let path = file.with_extension("views.json");
    let _lock = managed_file::lock(&path.with_extension("lock"))?;
    let snap = Snapshot::read(&path)?;
    snap.private()?;
    snap.write(&serde_json::to_string(grids)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grids_are_static_ordered_and_private_to_the_profile() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("a.json");
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let grid = Grid {
            id: Uuid::new_v4(),
            name: "Operations".into(),
            agents: vec![second, first],
            size: GridSize::default(),
            spans: BTreeMap::from([(first, 2)]),
        };
        write(&file, std::slice::from_ref(&grid))?;
        assert!(read(&tmp.path().join("b.json"))?.is_empty());
        let mut invalid = grid.clone();
        invalid.agents.push(first);
        assert!(write(&file, &[invalid]).is_err());
        assert!(write(&file, &[grid.clone(), grid.clone()]).is_err());
        let saved = read(&file)?.pop().unwrap();
        assert_eq!(saved.agents, grid.agents);
        assert_eq!(saved.spans[&first], 2);
        let mut empty = saved;
        empty.agents.clear();
        empty.spans.clear();
        write(&file, &[empty])?;
        assert!(read(&file)?[0].agents.is_empty());
        write(&file, &[])?;
        assert!(read(&file)?.is_empty());
        Ok(())
    }
}
