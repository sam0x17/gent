//! Chat-controlled appearance is display metadata. It neither renames the chat
//! nor changes membership, activity dates, or the registration generation.
use super::*;
use crate::messages::Profile;
use gent_protocol::directory::{Appearance, CHAT_ICONS};

impl Profile {
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..i64::MAX).contains(&self.revision),
            "invalid profile revision"
        );
        if let Some(icon) = self.icon.as_deref() {
            ensure!(CHAT_ICONS.contains(&icon), "use a listed chat icon or auto");
        }
        if let Some(color) = self.color.as_deref() {
            ensure!(
                gent_protocol::inbox::TAG_COLORS.contains(&color),
                "use a listed chat color or auto"
            );
        }
        Ok(())
    }

    fn appearance(self) -> Appearance {
        Appearance {
            icon: self.icon,
            color: self.color,
        }
    }
}

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_profiles(
        agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL, icon TEXT, color TEXT);",
    )?;
    Ok(())
}

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Profile> {
    Ok(Profile {
        revision: row.get(0)?,
        icon: row.get(1)?,
        color: row.get(2)?,
    })
}

pub(super) fn save(db: &Connection, id: &str, profile: &Profile) -> Result<()> {
    profile.validate()?;
    let changed = db.execute("INSERT INTO chat_profiles(agent,revision,icon,color) VALUES(?1,?2,?3,?4)
        ON CONFLICT(agent) DO UPDATE SET revision=excluded.revision,icon=excluded.icon,color=excluded.color
        WHERE excluded.revision>chat_profiles.revision",
        params![id,profile.revision,profile.icon,profile.color])?;
    if changed != 0 {
        // Desktop invalidates its avatar cache without touching message cursors.
        db.execute(
            "INSERT INTO metadata VALUES('profile_revision',1)
            ON CONFLICT(key) DO UPDATE SET value=value+1",
            [],
        )?;
    }
    Ok(())
}

pub(super) fn import_hosted(db: &Connection, source: &Connection, node: &str) -> Result<()> {
    if source.table_exists(None, "chat_profiles")? {
        let mut statement = source.prepare(
            "SELECT revision,icon,color,agent FROM chat_profiles
            WHERE agent IN (SELECT id FROM agents WHERE node_id=?1)",
        )?;
        for row in statement.query_map([node], |r| Ok((r.get::<_, String>(3)?, read(r)?)))? {
            let (id, profile) = row?;
            save(db, &id, &profile)?;
        }
    }
    Ok(())
}

impl StoreSession<'_> {
    pub(super) fn profile(&self, id: &str) -> Result<Option<Profile>> {
        Ok(self
            .db
            .prepare_cached("SELECT revision,icon,color FROM chat_profiles WHERE agent=?1")?
            .query_row([id], read)
            .optional()?)
    }

    pub(super) fn appearance(&self, id: &str) -> Result<Appearance> {
        Ok(self
            .profile(id)?
            .map(Profile::appearance)
            .unwrap_or_default())
    }

    pub(super) fn add_appearance(&self, id: &str, value: &mut Value) -> Result<()> {
        let appearance = self.appearance(id)?;
        if let Some(icon) = appearance.icon {
            value["icon"] = icon.into();
        }
        if let Some(color) = appearance.color {
            value["color"] = color.into();
        }
        Ok(())
    }

    pub(super) fn import_profile(&self, id: &str, profile: &Profile) -> Result<()> {
        save(self.db, id, profile)
    }

    pub(super) fn update_profile(
        &self,
        who: &Agent,
        icon: Option<String>,
        color: Option<String>,
    ) -> Result<()> {
        ensure!(
            icon.is_some() || color.is_some(),
            "provide icon or color, or use auto to reset either field"
        );
        let current = self.profile(&who.id)?;
        let previous = current.as_ref().map_or(0, |p| p.revision);
        let old = current.map(Profile::appearance).unwrap_or_default();
        let apply = |field: Option<String>, saved: &Option<String>| match field.as_deref() {
            None => saved.clone(),
            Some("auto") => None,
            Some(_) => field,
        };
        let profile = Profile {
            revision: self.timestamp.max(previous.saturating_add(1)),
            icon: apply(icon, &old.icon),
            color: apply(color, &old.color),
        };
        if old.icon == profile.icon && old.color == profile.color {
            return Ok(());
        }
        // Keep an explicit reset in replication so stale deliveries cannot undo it.
        save(self.db, &who.id, &profile)?;
        self.announce_activity(&who.id)
    }
}
