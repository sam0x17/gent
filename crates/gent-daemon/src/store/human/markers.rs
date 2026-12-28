//! Each kind of owner feedback has its own replication cursor. Editing a
//! marker must never change the original message sequence or notify as mail.
//! Only these fixed names enter SQL. Keep the original V27 handling format.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Stream {
    Handling,
    Reactions,
}
pub(super) const HANDLING: Stream = Stream::Handling;
pub(super) const REACTIONS: Stream = Stream::Reactions;

impl Stream {
    fn names(self) -> (&'static str, &'static str) {
        match self {
            HANDLING => ("handling", "handled"),
            REACTIONS => ("reactions", "reaction"),
        }
    }
}

pub(super) fn schema(db: &rusqlite::Connection) -> Result<()> {
    for stream in [HANDLING, REACTIONS] {
        let (name, field) = stream.names();
        let storage = match stream {
            HANDLING => "INTEGER NOT NULL",
            REACTIONS => "TEXT", // NULL is a replicated removal.
        };
        db.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS human_{name}(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE NOT NULL,
            clock INTEGER NOT NULL, origin TEXT NOT NULL, {field} {storage});
            CREATE INDEX IF NOT EXISTS human_{name}_clock ON human_{name}(clock);
            CREATE TABLE IF NOT EXISTS human_{name}_peers(
              peer TEXT PRIMARY KEY REFERENCES network_links(peer) ON DELETE CASCADE,
              link BLOB NOT NULL,cursor INTEGER NOT NULL);
            CREATE TRIGGER IF NOT EXISTS {name}_add AFTER INSERT ON human_{name}
              BEGIN UPDATE human_usage SET bytes=bytes+128; END;
            CREATE TRIGGER IF NOT EXISTS {name}_drop AFTER DELETE ON human_{name}
              BEGIN UPDATE human_usage SET bytes=bytes-128; END;"
        ))?;
    }
    Ok(())
}

impl StoreSession<'_> {
    pub(super) fn mark_revision(&self, stream: Stream) -> Result<i64> {
        let (name, _) = stream.names();
        Ok(self
            .db
            .prepare_cached(&format!("SELECT coalesce(max(seq),0) FROM human_{name}"))?
            .query_row([], |r| r.get(0))?)
    }

    pub(super) fn merge_mark(
        &self,
        stream: Stream,
        mid: &str,
        clock: i64,
        origin: &str,
        value: impl rusqlite::ToSql,
    ) -> Result<()> {
        if id(mid).is_err()
            || id(origin).is_err()
            || !(1..=MAX_REGISTRATION_GENERATION as i64).contains(&clock)
        {
            return Ok(());
        }
        let (name, field) = stream.names();
        if self
            .db
            .prepare_cached(&format!(
                "SELECT 1 FROM human_{name} WHERE id=?1 AND (clock,origin)>=(?2,?3)"
            ))?
            .exists(params![mid, clock, origin])?
        {
            return Ok(());
        }
        let replaced = self
            .db
            .execute(&format!("DELETE FROM human_{name} WHERE id=?1"), [mid])?;
        if replaced == 0
            && self
                .db
                .prepare_cached("SELECT 1 FROM human_usage WHERE bytes>?1")?
                .exists([MAX_STORAGE - 128])?
        {
            return Err(Full.into());
        }
        self.db.execute(
            &format!("INSERT INTO human_{name}(id,clock,origin,{field}) VALUES(?1,?2,?3,?4)"),
            params![mid, clock, origin, value],
        )?;
        Ok(())
    }

    pub(super) fn sync_marks(&self, stream: Stream, peer: &str, link: &[u8]) -> Result<()> {
        let (name, field) = stream.names();
        let mut q = self.db.prepare_cached(&format!(
            "SELECT seq,id,clock,origin,{field} FROM human_{name}
            WHERE seq>coalesce((SELECT cursor FROM human_{name}_peers WHERE peer=?1 AND link=?2),0)
            ORDER BY seq LIMIT 65"
        ))?;
        let mut rows = q.query(params![peer, link])?;
        let mut cursor = 0;
        let mut marks = Vec::new();
        while let Some(r) = rows.next()? {
            if marks.len() == 64 {
                self.db
                    .execute("INSERT OR IGNORE INTO presence_requests VALUES(?1)", [peer])?;
                break;
            }
            cursor = r.get::<_, i64>(0)?;
            let value = match stream {
                HANDLING => json!(r.get::<_, bool>(4)?),
                REACTIONS => json!(r.get::<_, Option<String>>(4)?),
            };
            marks.push(json!({
                "id":r.get::<_, String>(1)?, "clock":r.get::<_, i64>(2)?,
                "origin":r.get::<_, String>(3)?, (field):value
            }));
        }
        if !marks.is_empty()
            && self.queue_human_batch(
                peer,
                json!({
                    "scope":self.human_scope(), (name):marks
                }),
                None,
            )?
        {
            self.db.execute(
                &format!(
                    "INSERT OR REPLACE INTO human_{name}_peers(peer,link,cursor) VALUES(?1,?2,?3)"
                ),
                params![peer, link, cursor],
            )?;
        }
        Ok(())
    }
}
