//! Self-addressed wake schedules. Each due occurrence and its ordinary Gent
//! message commit together on the native machine that owns the registration.
use super::*;
use gent_protocol::wake_schedule::{Action, MAX_CONTEXT_BYTES, Schedule};
use serde::Serialize;
use std::time::Duration;

mod management;
mod spawn;
mod timing;

pub(super) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS wake_jobs (
        agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
        name TEXT NOT NULL, prompt TEXT NOT NULL, schedule TEXT NOT NULL, action TEXT NOT NULL,
        next_run_at INTEGER, retry_at INTEGER, on_start INTEGER NOT NULL,
        last_message_id TEXT REFERENCES messages(id) ON DELETE SET NULL,
        PRIMARY KEY(agent,name));
        CREATE TABLE IF NOT EXISTS quip_scheduled_wakes(
            message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
            sender TEXT NOT NULL, recipient TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS quip_job_receipts(
            message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
                REFERENCES wake_dispatches(message_id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS wake_spawn_budget(
            occurrence TEXT PRIMARY KEY, agent TEXT NOT NULL, claimed_at INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS wake_spawn_budget_time ON wake_spawn_budget(claimed_at);
        CREATE TABLE IF NOT EXISTS wake_job_runs(
            agent TEXT NOT NULL, name TEXT NOT NULL, id TEXT UNIQUE NOT NULL, scheduled_at INTEGER NOT NULL,
            state TEXT NOT NULL CHECK(state IN ('pending','claimed','started','failed')),
            child_id TEXT, error TEXT, retry_at INTEGER, PRIMARY KEY(agent,name),
            FOREIGN KEY(agent,name) REFERENCES wake_jobs(agent,name) ON DELETE CASCADE);
        CREATE INDEX IF NOT EXISTS wake_runs_pending ON wake_job_runs(id) WHERE state='pending';
        CREATE TABLE IF NOT EXISTS wake_job_retirements (
            agent TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY(agent,name),
            FOREIGN KEY(agent,name) REFERENCES wake_jobs(agent,name) ON DELETE CASCADE);
        CREATE TRIGGER IF NOT EXISTS wake_job_retirement_finished AFTER UPDATE OF state ON wake_job_runs
        WHEN OLD.state='claimed' AND NEW.state IN ('started','failed') BEGIN
            DELETE FROM wake_jobs WHERE agent=NEW.agent AND name=NEW.name AND
                EXISTS(SELECT 1 FROM wake_job_retirements WHERE agent=NEW.agent AND name=NEW.name);
        END;
        CREATE INDEX IF NOT EXISTS wake_jobs_due ON wake_jobs(COALESCE(retry_at,next_run_at))
        WHERE next_run_at IS NOT NULL;
        CREATE INDEX IF NOT EXISTS wake_jobs_message ON wake_jobs(last_message_id)
        WHERE last_message_id IS NOT NULL;
        CREATE TRIGGER IF NOT EXISTS wake_jobs_revoke AFTER UPDATE OF revoked ON agents
        WHEN NEW.revoked != 0 BEGIN DELETE FROM wake_jobs WHERE agent=NEW.id; END;",
    )?;
    Ok(())
}

#[derive(Serialize)]
struct Job {
    name: String,
    prompt: String,
    schedule: Schedule,
    action: Action,
    last_run: Option<Value>,
    next_run_at: Option<i64>,
    retry_at: Option<i64>,
    last_message_id: Option<String>,
}

const JOB_SELECT: &str = "SELECT j.name,j.prompt,j.schedule,j.action,j.next_run_at,j.retry_at,j.last_message_id,
    CASE WHEN r.id IS NOT NULL THEN json_object('id',r.id,'scheduled_at',r.scheduled_at,'state',r.state,
    'child_id',r.child_id,'error',r.error,'retry_at',r.retry_at) END, j.agent, a.name, a.provider FROM
    (SELECT * FROM wake_jobs j WHERE NOT EXISTS(SELECT 1 FROM wake_job_retirements t
        WHERE (t.agent,t.name)=(j.agent,j.name))) j
    JOIN agents a ON a.id=j.agent LEFT JOIN wake_job_runs r ON (r.agent,r.name)=(j.agent,j.name)";

impl Job {
    fn read(row: &rusqlite::Row<'_>) -> Result<Self> {
        Ok(Self {
            name: row.get(0)?,
            prompt: row.get(1)?,
            schedule: serde_json::from_str(&row.get::<_, String>(2)?)?,
            action: serde_json::from_str(&row.get::<_, String>(3)?)?,
            next_run_at: row.get(4)?,
            retry_at: row.get(5)?,
            last_message_id: row.get(6)?,
            last_run: row
                .get::<_, Option<String>>(7)?
                .map(|s| serde_json::from_str(&s))
                .transpose()?,
        })
    }
}

fn jobs(db: &Connection, agent: &str) -> Result<Vec<Job>> {
    let mut stmt = db.prepare(&format!("{JOB_SELECT} WHERE j.agent=?1 ORDER BY j.name"))?;
    let mut rows = stmt.query([agent])?;
    let mut jobs = Vec::new();
    while let Some(row) = rows.next()? {
        jobs.push(Job::read(row)?);
    }
    Ok(jobs)
}

fn job(db: &Connection, agent: &str, name: &str) -> Result<Option<Job>> {
    let mut stmt = db.prepare(&format!("{JOB_SELECT} WHERE j.agent=?1 AND j.name=?2"))?;
    let mut rows = stmt.query(params![agent, name])?;
    rows.next()?.map(Job::read).transpose()
}

impl StoreSession<'_> {
    pub(super) fn portable_jobs(&self, id: &str) -> Result<Vec<migrate::Job>> {
        Ok(jobs(self.db, id)?
            .into_iter()
            .map(|j| migrate::Job {
                name: j.name,
                prompt: j.prompt,
                schedule: j.schedule,
                action: j.action,
                next_run_at: j.next_run_at,
                retry_at: j.retry_at,
            })
            .collect())
    }
    pub(super) fn list_wake_jobs(&self, who: &Agent) -> Result<Value> {
        Ok(json!({"jobs": jobs(self.db, &who.id)?}))
    }

    pub(super) fn unschedule_wake(&self, who: &Agent, name: &str) -> Result<Value> {
        // Hide a cancelled job until its already-authorized launch reports an
        // outcome. A second cancellation sees the existing retirement.
        let retired = self.db.execute(
            "INSERT OR IGNORE INTO wake_job_retirements SELECT agent,name FROM wake_job_runs
             WHERE agent=?1 AND name=?2 AND state='claimed'",
            params![who.id, name],
        )?;
        let removed = if retired > 0 {
            self.db.execute("UPDATE wake_jobs SET next_run_at=NULL,retry_at=NULL,on_start=0 WHERE agent=?1 AND name=?2", params![who.id,name])?
        } else {
            self.db.execute(
                "DELETE FROM wake_jobs WHERE agent=?1 AND name=?2 AND NOT EXISTS(
                SELECT 1 FROM wake_job_retirements WHERE agent=?1 AND name=?2)",
                params![who.id, name],
            )?
        };
        Ok(json!({"name":name, "removed":removed != 0}))
    }

    pub(super) fn schedule_wake(
        &mut self,
        who: &Agent,
        name: &str,
        prompt: &str,
        schedule: &Schedule,
        action: &Action,
    ) -> Result<Value> {
        self.install_wake(who, name, prompt, schedule, action, None)
    }

    pub(super) fn install_wake(
        &mut self,
        who: &Agent,
        name: &str,
        prompt: &str,
        schedule: &Schedule,
        action: &Action,
        moved: Option<Option<i64>>,
    ) -> Result<Value> {
        ensure!(
            who.node_id == self.identity.node.id(),
            "scheduled wakes require a native chat with a wake adapter"
        );
        ensure!(
            !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "use a 1–64 character job name with letters, digits, hyphens or underscores"
        );
        ensure!(
            !prompt.trim().is_empty() && prompt.len() <= 4096,
            "wake prompt must contain 1–4096 UTF-8 bytes"
        );
        if let Action::NewChat { context } = action {
            ensure!(
                matches!(who.provider.as_str(), "codex" | "claude-code"),
                "new_chat requires a Codex or Claude Code registration"
            );
            ensure!(
                context.len() <= MAX_CONTEXT_BYTES,
                "new chat context exceeds {MAX_CONTEXT_BYTES} UTF-8 bytes"
            );
        }
        if let Some(job) = job(self.db, &who.id, name)?
            && job.prompt == prompt
            && &job.schedule == schedule
            && &job.action == action
        {
            return Ok(serde_json::to_value(job)?);
        }
        let other_jobs: usize = self.db.query_row(
            "SELECT count(*) FROM wake_jobs WHERE agent=?1 AND name!=?2",
            params![who.id, name],
            |r| r.get(0),
        )?;
        ensure!(other_jobs < 32, "a chat can store up to 32 wake jobs");
        // Migrating an existing schedule preserves its original occurrence,
        // including an already completed one-time wake.
        let due = match moved {
            Some(due) => due,
            None => timing::first(schedule, self.timestamp)?,
        };
        // Persist the service identity before delivery so a restricted cluster
        // can grant this sender access even if the first wake is denied.
        self.service_agent("wake_scheduler_credential", "Gent Scheduler", "scheduler")?;
        self.db.execute(
            "DELETE FROM wake_job_retirements WHERE agent=?1 AND name=?2",
            params![who.id, name],
        )?;
        // A launcher may already hold this occurrence ID. Its result must still
        // finalize that claim after an edit, before the next child can launch.
        self.db.execute(
            "DELETE FROM wake_job_runs WHERE agent=?1 AND name=?2 AND state!='claimed'",
            params![who.id, name],
        )?;
        self.db.execute("INSERT INTO wake_jobs(agent,name,prompt,schedule,next_run_at,on_start,action) VALUES(?1,?2,?3,?4,?5,?6,?7)
            ON CONFLICT(agent,name) DO UPDATE SET prompt=excluded.prompt,schedule=excluded.schedule,
            next_run_at=excluded.next_run_at,on_start=excluded.on_start,action=excluded.action,retry_at=NULL,last_message_id=NULL",
            params![who.id,name,prompt,serde_json::to_string(schedule)?,due,timing::on_start(schedule),serde_json::to_string(action)?])?;
        let saved = job(self.db, &who.id, name)?.context("wake job missing after save")?;
        Ok(serde_json::to_value(saved)?)
    }

    // Returns true only when the transaction created a message for transport.
    fn enqueue_wake_job(&mut self, agent: &str, name: &str) -> Result<bool> {
        let (prompt, schedule, action, due, pending_message, run_state): (String,String,String,i64,Option<String>, Option<String>) = self.db.query_row(
            "SELECT j.prompt,j.schedule,j.action,j.next_run_at,(SELECT m.id FROM messages m
             LEFT JOIN wake_dispatches w ON w.message_id=m.id
             WHERE m.id=j.last_message_id AND m.acknowledged=0 AND json_extract(m.payload,'$.expires_at')>?3
             AND json_extract(w.payload,'$.inbox_seen_at') IS NULL
             AND NOT EXISTS(SELECT 1 FROM quip_job_receipts q WHERE q.message_id=m.id)), r.state
             FROM wake_jobs j LEFT JOIN wake_job_runs r USING(agent,name) WHERE j.agent=?1 AND j.name=?2", params![agent,name,self.timestamp],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?)))?;
        let schedule: Schedule = serde_json::from_str(&schedule)?;
        let next = timing::following(&schedule, due, self.timestamp)?;
        let mut message = None;
        let action: Action = serde_json::from_str(&action)?;
        let new_chat = matches!(action, Action::NewChat { .. });
        let blocked = if new_chat {
            matches!(run_state.as_deref(), Some("pending" | "claimed"))
        } else if let Some(id) = pending_message {
            // A previous daemon may already have recorded the receipt before
            // the upgrade. Recover it at the next deadline without resending.
            match wake::record(self.db, &id)? {
                Some(record) if record.agent == agent => !self.note_quip_job_receipt(&record)?,
                _ => true,
            }
        } else {
            false
        };
        // Preserve the original final deadline if a replacement one-shot (or
        // finite cron) comes due while the earlier child launch is unresolved.
        if new_chat
            && next.is_none()
            && !timing::on_start(&schedule)
            && run_state.as_deref() == Some("claimed")
        {
            self.db.execute(
                "UPDATE wake_jobs SET retry_at=?3 WHERE agent=?1 AND name=?2",
                params![agent, name, self.timestamp.saturating_add(60)],
            )?;
            return Ok(false);
        }
        if new_chat && !blocked {
            self.queue_wake_spawn(agent, name, due)?;
        } else if !blocked {
            let sender =
                self.service_agent("wake_scheduler_credential", "Gent Scheduler", "scheduler")?;
            let request = uuid::Uuid::new_v7(uuid::Timestamp::from_unix(
                uuid::NoContext,
                self.timestamp as u64,
                0,
            ))
            .to_string();
            let sent = self.send(
                &sender,
                agent,
                &request,
                format!("Scheduled wake for your job {name}.\n\n{prompt}"),
                vec![],
                SendContext::default(),
            )?;
            let id = sent["message_id"]
                .as_str()
                .context("scheduled message ID missing")?;
            // Only this transaction can attest to a local scheduler occurrence.
            // The job pointer can change or disappear before Quip accepts the
            // mail. Keep provenance with the message, never infer it on upgrade.
            if sent["duplicate"] == false {
                self.db.execute(
                    "INSERT INTO quip_scheduled_wakes(message_id,sender,recipient)
                     SELECT ?1,?2,id FROM agents
                     WHERE id=?3 AND node_id=?4 AND provider='quip' AND revoked=0",
                    params![id, sender.id, agent, self.identity.node.id()],
                )?;
            }
            message = Some(id.to_owned());
        }
        // Give an outstanding delivery up to five seconds before reading it
        // again on a high-frequency schedule. next_run_at retains its cadence.
        let recheck = self.timestamp.saturating_add(5);
        let retry = (blocked && next.is_some_and(|at| at < recheck)).then_some(recheck);
        self.db.execute("UPDATE wake_jobs SET next_run_at=?3,retry_at=?5,last_message_id=COALESCE(?4,last_message_id)
            WHERE agent=?1 AND name=?2",params![agent,name,next,message,retry])?;
        Ok(message.is_some())
    }
}

impl Store {
    /// Only the live daemon arms @reboot jobs. Opening a store for inspection does not.
    pub(crate) fn arm_start_wakes(&self) -> Result<()> {
        self.db.execute(
            "UPDATE wake_jobs SET next_run_at=?1 WHERE on_start=1 AND next_run_at IS NULL",
            [now()],
        )?;
        Ok(())
    }
}

pub(crate) fn invalidate_occurrences(
    db: &Connection,
    local_node: &str,
    updates: &[gent_crypto::SignedState],
) -> Result<()> {
    if !updates.iter().any(|update| {
        update.state.nodes.get(local_node).is_some_and(|n| {
            n.suspension_revision > 0 && n.suspension_revision == update.state.revision
        })
    }) {
        return Ok(());
    }
    // This is the signed authority transaction. Include work accumulated while
    // the daemon was offline, even when pause and resume arrive together.
    let now = requests::diagnostic_clock(db, now())?;
    db.execute("DELETE FROM wake_job_runs WHERE state='pending'", [])?;
    db.execute(
        "UPDATE wake_jobs SET last_message_id=NULL WHERE last_message_id IS NOT NULL",
        [],
    )?;
    let mut due =
        db.prepare("SELECT agent,name,schedule,next_run_at FROM wake_jobs WHERE next_run_at<=?1")?;
    let jobs = due
        .query_map([now], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (agent, name, schedule, at) in jobs {
        let next = timing::following(&serde_json::from_str(&schedule)?, at, now)?;
        db.execute(
            "UPDATE wake_jobs SET next_run_at=?3,retry_at=NULL WHERE agent=?1 AND name=?2",
            params![agent, name, next],
        )?;
    }
    Ok(())
}

enum Next {
    Wait(Option<Duration>),
    Due {
        agent: String,
        name: String,
        scheduled_at: i64,
        revision: u64,
    },
}

// Never contact the service for an idle schedule or hold the store lock over HTTP.
pub(crate) async fn poll(store: Arc<std::sync::Mutex<Store>>) -> Result<Option<Duration>> {
    let next = crate::access::run(store.clone(), "scheduled wake", |s| s.next_wake()).await?;
    match next {
        Next::Wait(delay) => Ok(delay),
        Next::Due {
            agent,
            name,
            scheduled_at,
            revision,
        } => {
            crate::sync::admission::local_data(store.clone(), vec![]).await?;
            crate::access::run(store, "scheduled wake", move |s| {
                s.process_due_wake(&agent, &name, scheduled_at, revision)
            })
            .await?;
            Ok(Some(Duration::ZERO))
        }
    }
}

impl Store {
    fn next_wake(&self) -> Result<Next> {
        let now = requests::diagnostic_clock(&self.db, now())?;
        let first: Option<(String,String,i64,i64)> = self.db.query_row(
            "SELECT agent,name,next_run_at,COALESCE(retry_at,next_run_at) FROM wake_jobs WHERE next_run_at IS NOT NULL
            ORDER BY COALESCE(retry_at,next_run_at) LIMIT 1",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let Some((agent, name, scheduled_at, ready)) = first else {
            return Ok(Next::Wait(None));
        };
        if ready > now {
            return Ok(Next::Wait(Some(Duration::from_secs(
                (ready - now).min(60) as u64
            ))));
        }
        Ok(Next::Due {
            agent,
            name,
            scheduled_at,
            revision: self.identity.state(&self.db)?.checkpoint().revision,
        })
    }

    fn process_due_wake(
        &self,
        agent: &str,
        name: &str,
        scheduled_at: i64,
        revision: u64,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let now = requests::diagnostic_clock(&tx, now())?;
        let state = self.identity.state(&tx)?;
        if state.checkpoint().revision != revision
            || !tx
                .prepare_cached(
                    "SELECT 1 FROM wake_jobs WHERE agent=?1 AND name=?2 AND next_run_at=?3
                  AND COALESCE(retry_at,next_run_at)<=?4",
                )?
                .exists(params![agent, name, scheduled_at, now])?
        {
            return Ok(());
        }
        ensure!(
            state.may_exchange_data(self.local_node_id()),
            "node messaging is suspended"
        );
        let result = (|| {
            state.authorize_node(
                self.identity.node.id(),
                &self.identity.node.public_key(),
                now as u64,
            )?;
            let mut session = self.network_session(&tx, state);
            session.timestamp = requests::clock(&tx, now)?;
            session.enqueue_wake_job(agent, name)
        })();
        match result {
            Err(error) => {
                // Roll back even a partially created service identity or message. One
                // denied job must not block other recipients or lose a one-shot wake.
                tx.rollback()?;
                self.db.execute(
                    "UPDATE wake_jobs SET retry_at=?3 WHERE agent=?1 AND name=?2",
                    params![agent, name, now + 60],
                )?;
                eprintln!("Gent scheduled wake deferred: {error}");
            }
            Ok(sent_message) => {
                tx.commit()?;
                if sent_message {
                    self.sync_wakeup.notify_one();
                }
            }
        }
        Ok(())
    }
}
