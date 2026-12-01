//! Local window geometry for this Desktop profile, in logical display units.
use crate::managed_file::{self, Snapshot};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};

type Sizes = BTreeMap<String, [i32; 2]>;
const FILE: &str = "desktop-tray-sizes.json";
const DOCK_FILE: &str = "desktop-tray-dock.json";

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    SaveTraySize {
        display: String,
        width: i32,
        height: i32,
    },
    SaveTrayDock {
        display: String,
        offset: i32,
    },
}

fn valid_display(display: &str) -> bool {
    !display.is_empty() && display.len() <= 512 && !display.chars().any(char::is_control)
}

fn read(home: &Path) -> Result<(Snapshot, Sizes)> {
    let snapshot = Snapshot::read(&home.join(FILE))?;
    snapshot.private()?;
    let sizes = snapshot
        .text
        .as_deref()
        .and_then(|text| serde_json::from_str::<Sizes>(text).ok())
        .unwrap_or_default();
    Ok((snapshot, sizes))
}

pub(super) fn initial(home: &Path) -> Result<Option<Vec<u8>>> {
    let (_, sizes) = read(home)?;
    let snapshot = Snapshot::read(&home.join(DOCK_FILE))?;
    snapshot.private()?;
    let dock = snapshot
        .text
        .as_deref()
        .and_then(|s| serde_json::from_str::<(String, i32)>(s).ok())
        .filter(|(display, offset)| valid_display(display) && (0..=10_000).contains(offset));
    if sizes.is_empty() && dock.is_none() {
        return Ok(None);
    }
    let mut startup = serde_json::json!({ "tray_sizes": sizes });
    if let Some(dock) = dock {
        startup["tray_dock"] = serde_json::json!(dock);
    }
    let mut bytes = serde_json::to_vec(&startup)?;
    bytes.push(b'\n');
    Ok(Some(bytes))
}

impl Request {
    pub(super) fn save(self, home: &Path) -> Result<()> {
        match self {
            Self::SaveTraySize {
                display,
                width,
                height,
            } => {
                ensure!(
                    valid_display(&display) && width > 0 && height > 0,
                    "invalid dashboard window size"
                );
                let _lock = managed_file::lock(&home.join("desktop-tray-sizes.lock"))?;
                let (snapshot, mut sizes) = read(home)?;
                sizes.insert(display, [width, height]);
                snapshot.write(&serde_json::to_string(&sizes)?)
            }
            Self::SaveTrayDock { display, offset } => {
                // The offset is a fraction of the usable horizontal travel, in ten-thousandths.
                ensure!(
                    valid_display(&display) && (0..=10_000).contains(&offset),
                    "invalid dashboard dock position"
                );
                let file = home.join(DOCK_FILE);
                let _lock = managed_file::lock(&file.with_extension("lock"))?;
                let snapshot = Snapshot::read(&file)?;
                snapshot.private()?;
                snapshot.write(&serde_json::to_string(&(display, offset))?)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_profile_sizes_and_preserve_other_displays() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let home = profile.path();
        let save = |display: &str, width, height| {
            Request::SaveTraySize {
                display: display.to_owned(),
                width,
                height,
            }
            .save(home)
        };
        assert!(initial(home)?.is_none());
        save("display-a", 700, 430)?;
        save("display-b", 520, 640)?;
        save("display-a", 830, 500)?;
        assert!(save("display-b", -1, 100).is_err());
        let startup = initial(home)?.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&startup)?,
            serde_json::json!({"tray_sizes":{"display-a":[830,500], "display-b":[520,640]}})
        );
        assert!(initial(tempfile::tempdir()?.path())?.is_none());
        Ok(())
    }

    #[test]
    fn last_dock_survives_restart_independently_of_per_display_sizes() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let home = profile.path();
        let dock = |name: &str, offset| {
            Request::SaveTrayDock {
                display: name.into(),
                offset,
            }
            .save(home)
        };
        dock("left", 0)?;
        dock("right", 10_000)?;
        Request::SaveTraySize {
            display: "left".into(),
            width: 600,
            height: 400,
        }
        .save(home)?;
        assert!(dock("bad\nname", 42).is_err());
        assert!(dock("left", 10_001).is_err());
        let stored: serde_json::Value = serde_json::from_slice(&initial(home)?.unwrap())?;
        assert_eq!(
            stored,
            serde_json::json!({"tray_sizes":{"left":[600,400]},"tray_dock":["right",10_000]})
        );
        Ok(())
    }
}
