//! Every ingress path, including peer delivery and the local scheduler,
//! writes through the daemon's one SQLite connection. Collapse a transaction
//! to one hint per audience. The store lock serializes the subsequent reads
//! with the commit. A hint never carries data or authorizes delivery.
use rusqlite::{Connection, hooks::Action};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering::Relaxed},
};
use tokio::sync::{Notify, watch};

const MAIL: u8 = 1;
const INBOX: u8 = 2;
const ATTACHMENT: u8 = 4;

#[derive(Default, Clone)]
pub(crate) struct Changes {
    pub(crate) mail: watch::Sender<()>,
    pub(crate) inbox: watch::Sender<()>,
}

impl super::Store {
    pub(crate) fn watch_changes(&self, changes: &Changes) {
        changes
            .clone()
            .attach(&self.db, self.attachment_wakeup.clone());
    }
}

impl Changes {
    fn attach(self, db: &Connection, attachments: Arc<Notify>) {
        let flags = Arc::new(AtomicU8::new(0));
        let edits = flags.clone();
        db.update_hook(Some(
            move |op: Action, schema: &str, table: &str, _: i64| {
                if schema != "main" {
                    return;
                }
                let audience = match table {
                    "messages" if op == Action::SQLITE_INSERT => MAIL,
                    "agent_files" if op != Action::SQLITE_DELETE => ATTACHMENT,
                    "human_items"
                    | "human_handling"
                    | "human_reactions"
                    | "human_owner_profile"
                    | "secret_answers" => INBOX,
                    _ => return,
                };
                edits.fetch_or(audience, Relaxed);
            },
        ));
        let rollback = flags.clone();
        db.rollback_hook(Some(move || rollback.store(0, Relaxed)));
        db.commit_hook(Some(move || {
            let changed = flags.swap(0, Relaxed);
            if changed & MAIL != 0 {
                self.mail.send_replace(());
            }
            if changed & INBOX != 0 {
                self.inbox.send_replace(());
            }
            if changed & ATTACHMENT != 0 {
                attachments.notify_one();
            }
            false
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn changes_follow_commit_and_feedback_never_wakes_chat_workers() -> rusqlite::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE messages(ack); CREATE TABLE agent_files(id);
            CREATE TABLE human_items(id); CREATE TABLE human_reactions(id);",
        )?;
        let changes = Changes::default();
        let mut codex = changes.mail.subscribe();
        let quip = changes.mail.subscribe();
        let mut desktop = changes.inbox.subscribe();
        let attachments = Arc::new(Notify::new());
        changes.attach(&db, attachments.clone());
        db.execute_batch(
            "BEGIN; INSERT INTO messages VALUES(0);
            INSERT INTO human_items VALUES(1);",
        )?;
        assert!(!codex.has_changed().unwrap() && !desktop.has_changed().unwrap());
        db.execute_batch("ROLLBACK; INSERT INTO human_reactions VALUES(1);")?;
        assert!(!codex.has_changed().unwrap() && desktop.has_changed().unwrap());
        desktop.borrow_and_update();
        db.execute_batch(
            "BEGIN; INSERT INTO messages VALUES(0),(0);
            INSERT INTO human_items VALUES(2); COMMIT;",
        )?;
        assert!(codex.has_changed().unwrap() && quip.has_changed().unwrap());
        assert!(desktop.has_changed().unwrap());
        codex.borrow_and_update();
        db.execute_batch("UPDATE messages SET ack=1;")?;
        assert!(!codex.has_changed().unwrap());
        db.execute_batch("INSERT INTO agent_files VALUES(8);")?;
        tokio::time::timeout(std::time::Duration::from_secs(1), attachments.notified())
            .await
            .unwrap();
        assert!(!codex.has_changed().unwrap());
        Ok(())
    }
}
