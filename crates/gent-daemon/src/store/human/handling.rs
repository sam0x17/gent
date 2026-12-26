//! Manual Inbox triage is independent of read markers and submitted answers.
//! Keep its own cursor so it can never notify as new mail or change a message's
//! ordering. A newer resolution supersedes a prior manual choice.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    id: String,
    clock: i64,
    origin: String,
    handled: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Changes {
    scope: String,
    handling: Vec<Mark>,
}

pub(super) fn schema(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS human_handling(
        seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE NOT NULL,
        clock INTEGER NOT NULL, origin TEXT NOT NULL, handled INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS human_handling_clock ON human_handling(clock);
        CREATE TABLE IF NOT EXISTS human_handling_peers(
          peer TEXT PRIMARY KEY REFERENCES network_links(peer) ON DELETE CASCADE,
          link BLOB NOT NULL,cursor INTEGER NOT NULL);
        CREATE TRIGGER IF NOT EXISTS handling_add AFTER INSERT ON human_handling
          BEGIN UPDATE human_usage SET bytes=bytes+128; END;
        CREATE TRIGGER IF NOT EXISTS handling_drop AFTER DELETE ON human_handling
          BEGIN UPDATE human_usage SET bytes=bytes-128; END;
        CREATE VIEW IF NOT EXISTS human_questions AS
          SELECT m.seq,c.doc AS closed,
            CASE WHEN (h.clock,h.origin) > (coalesce(c.clock,m.clock),coalesce(c.origin,m.origin))
              THEN h.handled ELSE NULL END AS manual
          FROM human_items m
          LEFT JOIN human_items c ON c.k='closed/'||substr(m.k,3)
          LEFT JOIN human_handling h ON h.id=substr(m.k,3)
          WHERE m.k GLOB 'm/*';",
    )?;
    Ok(())
}

impl StoreSession<'_> {
    pub(super) fn handling_revision(&self) -> Result<i64> {
        Ok(self
            .db
            .query_row("SELECT coalesce(max(seq),0) FROM human_handling", [], |r| {
                r.get(0)
            })?)
    }

    pub(super) fn mark_handled(&self, message_id: String, handled: bool) -> Result<Value> {
        id(&message_id)?;
        let entry = self.human_entry(&message_id)?.context(UNAVAILABLE)?;
        ensure!(
            !entry.deleted && !entry.user && (entry.question || entry.private_entry()),
            UNAVAILABLE
        );
        // A mark never alters an answer, withdraws a request, or reopens private entry.
        self.write_handling(message_id, handled)?;
        self.sync_human()?;
        Ok(json!({"handled":handled}))
    }

    pub(super) fn write_handling(&self, id: String, handled: bool) -> Result<()> {
        self.merge_handling(Mark {
            id,
            clock: self.human_clock()?,
            origin: self.identity.node.id().to_owned(),
            handled,
        })
    }

    fn merge_handling(&self, mark: Mark) -> Result<()> {
        let newer = self
            .db
            .prepare_cached("SELECT 1 FROM human_handling WHERE id=?1 AND (clock,origin)>=(?2,?3)")?
            .exists(params![mark.id, mark.clock, mark.origin])?;
        if newer {
            return Ok(());
        }
        let replaced = self
            .db
            .execute("DELETE FROM human_handling WHERE id=?1", [&mark.id])?;
        if replaced == 0
            && self
                .db
                .prepare_cached("SELECT 1 FROM human_usage WHERE bytes>?1")?
                .exists([MAX_STORAGE - 128])?
        {
            return Err(Full.into());
        }
        self.db.execute(
            "INSERT INTO human_handling(id,clock,origin,handled) VALUES(?1,?2,?3,?4)",
            params![mark.id, mark.clock, mark.origin, mark.handled],
        )?;
        Ok(())
    }

    pub(super) fn sync_handling(&self, peer: &str, link: &[u8]) -> Result<()> {
        let mut q = self.db.prepare_cached("SELECT seq,id,clock,origin,handled FROM human_handling
            WHERE seq>coalesce((SELECT cursor FROM human_handling_peers WHERE peer=?1 AND link=?2),0)
            ORDER BY seq LIMIT 65")?;
        let mut rows = q.query(params![peer, link])?;
        let mut cursor = 0;
        let mut handling = Vec::new();
        while let Some(r) = rows.next()? {
            if handling.len() == 64 {
                self.db
                    .execute("INSERT OR IGNORE INTO presence_requests VALUES(?1)", [peer])?;
                break;
            }
            cursor = r.get::<_, i64>(0)?;
            handling.push(Mark {
                id: r.get(1)?,
                clock: r.get(2)?,
                origin: r.get(3)?,
                handled: r.get(4)?,
            });
        }
        if handling.is_empty() {
            return Ok(());
        }
        let changes = serde_json::to_value(Changes {
            scope: self.human_scope(),
            handling,
        })?;
        if self.queue_human_batch(peer, changes, None)? {
            self.db.execute(
                "INSERT OR REPLACE INTO human_handling_peers(peer,link,cursor) VALUES(?1,?2,?3)",
                params![peer, link, cursor],
            )?;
        }
        Ok(())
    }

    pub(super) fn receive_handling(&self, value: Value) -> Result<()> {
        let Ok(changes) = serde_json::from_value::<Changes>(value) else {
            return Ok(());
        };
        if changes.scope != self.human_scope() || changes.handling.len() > 64 {
            return Ok(());
        }
        let before = self.handling_revision()?;
        for mark in changes.handling {
            if id(&mark.id).is_ok()
                && id(&mark.origin).is_ok()
                && (1..=MAX_REGISTRATION_GENERATION as i64).contains(&mark.clock)
            {
                self.replica_result(self.merge_handling(mark))?;
            }
        }
        if self.handling_revision()? != before {
            self.sync_human()?;
        }
        Ok(())
    }
}
