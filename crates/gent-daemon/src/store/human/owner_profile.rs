//! One private presentation identity per account. Keep it outside the feed
//! sequence so edits cannot cause notifications or disturb older readers.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use gent_protocol::inbox::OwnerProfile;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    scope: String,
    clock: i64,
    origin: String,
    owner_profile: OwnerProfile,
}

impl Record {
    fn validate(&self) -> Result<()> {
        id(&self.origin)?;
        ensure!(
            (1..=MAX_REGISTRATION_GENERATION as i64).contains(&self.clock),
            "invalid profile version"
        );
        let p = &self.owner_profile;
        ensure!(
            inbox::valid_username(&p.username),
            "Use 1–40 letters, digits, dots, underscores or dashes, starting with a letter or digit."
        );
        if let Some(name) = &p.display_name {
            config::label(name)?;
            ensure!(
                name.trim() == name
                    && !name.contains(['\u{2028}', '\u{2029}'])
                    && !name
                        .chars()
                        .any(|c| matches!(c,'\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')),
                "Invalid display name"
            );
        }
        // Only a fixed-size pixel buffer can cross the bridge or the mesh.
        // This also bounds work before decoding, with no image parser here.
        if let Some(pixels) = &p.avatar {
            ensure!(
                pixels.len() == 87384
                    && STANDARD
                        .decode(pixels)
                        .is_ok_and(|b| b.len() == 128 * 128 * 4),
                "Expected a 128 × 128 RGBA avatar"
            );
        }
        Ok(())
    }
}

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS human_owner_profile(
        scope TEXT PRIMARY KEY, clock INTEGER NOT NULL, origin TEXT NOT NULL,
        version TEXT NOT NULL, record TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS human_profile_sent(
        peer TEXT PRIMARY KEY REFERENCES network_links(peer) ON DELETE CASCADE,
        link BLOB NOT NULL, version TEXT NOT NULL);",
    )?;
    Ok(())
}

impl StoreSession<'_> {
    pub(super) fn profile_version(&self) -> Result<String> {
        Ok(self
            .db
            .query_row(
                "SELECT version FROM human_owner_profile WHERE scope=?1",
                [self.human_scope()],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    pub(super) fn owner_profile(&self) -> Result<Value> {
        let scope = self.human_scope();
        let record: Option<String> = self
            .db
            .query_row(
                "SELECT record FROM human_owner_profile WHERE scope=?1",
                [&scope],
                |r| r.get(0),
            )
            .optional()?;
        let profile = record
            .as_deref()
            .map(serde_json::from_str::<Record>)
            .transpose()?
            .map(|r| r.owner_profile);
        Ok(json!({"inbox":scope, "version": self.profile_version()?, "profile": profile}))
    }

    pub(super) fn save_owner_profile(
        &self,
        scope: String,
        expected: String,
        profile: OwnerProfile,
    ) -> Result<Value> {
        ensure!(
            scope == self.human_scope() && self.profile_version()? == expected,
            "Profile changed on another device. Reload it before saving."
        );
        let clock = self.db.query_row(
            "SELECT coalesce(max(clock),0)+1 FROM human_owner_profile WHERE scope=?1",
            [&scope],
            |r| r.get(0),
        )?;
        let record = Record {
            scope,
            clock,
            origin: self.identity.node.id().into(),
            owner_profile: profile,
        };
        record.validate()?;
        self.merge_profile(record)?;
        self.owner_profile()
    }

    fn merge_profile(&self, record: Record) -> Result<()> {
        let raw = serde_json::to_string(&record)?;
        // Concurrent offline saves converge on the same complete profile.
        if self.db.execute(
            "INSERT INTO human_owner_profile VALUES(?1,?2,?3,?4,?5)
            ON CONFLICT(scope) DO UPDATE SET clock=excluded.clock,origin=excluded.origin,
            version=excluded.version,record=excluded.record
            WHERE (excluded.clock,excluded.origin) > (clock,origin)",
            params![record.scope, record.clock, record.origin, hash(&raw), raw],
        )? != 0
        {
            self.sync_human()?;
        }
        Ok(())
    }

    pub(super) fn receive_owner_profile(&self, value: Value) -> Result<()> {
        if let Ok(record) = serde_json::from_value::<Record>(value)
            && record.scope == self.human_scope()
            && record.validate().is_ok()
        {
            self.merge_profile(record)?;
        }
        Ok(())
    }

    pub(super) fn sync_owner_profile(&self, peer: &str, link: &[u8]) -> Result<()> {
        // Separate encrypted event so a rollback cannot lose adjacent posts.
        let pending: Option<(String,String)> = self.db.query_row(
            "SELECT version,record FROM human_owner_profile p WHERE scope=?1 AND NOT EXISTS(
             SELECT 1 FROM human_profile_sent s WHERE s.peer=?2 AND s.link=?3 AND s.version=p.version)",
            params![self.human_scope(), peer, link], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        if let Some((version, raw)) = pending
            && self.queue_human_batch(peer, serde_json::from_str(&raw)?, None)?
        {
            self.db.execute(
                "INSERT OR REPLACE INTO human_profile_sent VALUES(?1,?2,?3)",
                params![peer, link, version],
            )?;
        }
        Ok(())
    }
}
