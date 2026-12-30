//! Manual Inbox triage is independent of read markers and submitted answers.
//! Keep its own cursor so it can never notify as new mail or change a message's
//! ordering. A newer resolution supersedes a prior manual choice.
use super::{markers::HANDLING, *};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    id: String,
    clock: i64,
    origin: String,
    handled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Changes {
    scope: String,
    handling: Vec<Mark>,
}

pub(super) fn schema(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch(
        "CREATE VIEW IF NOT EXISTS human_questions AS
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
    pub(super) fn mark_handled(&self, message_id: String, handled: bool) -> Result<Value> {
        id(&message_id)?;
        let entry = self.human_entry(&message_id)?.context(UNAVAILABLE)?;
        ensure!(
            !entry.deleted && !entry.user && (entry.question || entry.private_entry()),
            UNAVAILABLE
        );
        // A mark never alters an answer, withdraws a request, or reopens private entry.
        let before = self.mark_revision(HANDLING)?;
        self.write_handling(message_id, handled)?;
        self.sync_human()?;
        Ok(self.marker_receipt(
            json!({"handled":handled}),
            before,
            self.mark_revision(HANDLING)?,
        ))
    }

    pub(super) fn write_handling(&self, id: String, handled: bool) -> Result<()> {
        self.merge_mark(
            HANDLING,
            &id,
            self.human_clock()?,
            self.identity.node.id(),
            handled,
        )
    }

    pub(super) fn receive_handling(&self, value: Value) -> Result<()> {
        let Ok(changes) = serde_json::from_value::<Changes>(value) else {
            return Ok(());
        };
        if changes.scope != self.human_scope() || changes.handling.len() > 64 {
            return Ok(());
        }
        let before = self.mark_revision(HANDLING)?;
        for mark in changes.handling {
            self.replica_result(self.merge_mark(
                HANDLING,
                &mark.id,
                mark.clock,
                &mark.origin,
                mark.handled,
            ))?;
        }
        if self.mark_revision(HANDLING)? != before {
            self.sync_human()?;
        }
        Ok(())
    }
}
