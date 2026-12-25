//! Deletion belongs to the account Inbox. Never recall a Gent exchange or
//! remove its replies. Retain the IDs and fingerprint for late replies and
//! exact retries, including fan-out submissions spanning multiple chats.
use super::*;

impl Entry {
    pub(super) fn redact(&mut self) {
        self.card = None;
        self.question = false;
        self.text = "Message deleted".into();
        self.tags.clear();
        self.fields.clear();
        self.attachments.clear();
    }
}

impl StoreSession<'_> {
    pub(super) fn deletions(&self, after: i64) -> Result<Value> {
        let mut stmt = self.db.prepare(
            "SELECT seq,substr(k,3) FROM human_items WHERE deleted=1 AND seq>?1 ORDER BY seq LIMIT 256",
        )?;
        let mut rows = stmt.query([after])?;
        let mut ids = Vec::<String>::new();
        let mut through = after;
        while let Some(row) = rows.next()? {
            through = row.get(0)?;
            ids.push(row.get(1)?);
        }
        Ok(json!({"inbox":self.human_scope(),"through":through,"ids":ids}))
    }

    pub(super) fn delete_messages(&self, ids: &[String]) -> Result<Value> {
        ensure!(
            (1..=2048).contains(&ids.len())
                && ids.iter().collect::<BTreeSet<_>>().len() == ids.len(),
            "select one message or its visible room copies"
        );
        let mut batch = None;
        let mut removed = 0;
        for mid in ids {
            id(mid)?;
            let mut entry = self.human_entry(mid)?.context(UNAVAILABLE)?;
            if ids.len() > 1 {
                ensure!(
                    entry.user && entry.reply_to.is_none(),
                    "select one room submission"
                );
                let submission = entry.submission.as_ref().context(UNAVAILABLE)?;
                ensure!(
                    batch.get_or_insert_with(|| submission.clone()) == submission,
                    "select one room submission"
                );
            }
            if entry.deleted {
                continue;
            }
            // Older clients show a read, redacted placeholder. Queue the read
            // first so even a split replication batch cannot alert on it.
            if !entry.user && self.human_doc(&format!("read/{mid}"))?.is_none() {
                self.human_put(Doc::Read { id: mid.clone() })?;
            }
            entry.deleted = true;
            self.human_put(Doc::Entry(entry))?;
            removed += 1;
        }
        if removed > 0 {
            self.sync_human()?;
        }
        Ok(json!({"deleted":removed}))
    }
}
