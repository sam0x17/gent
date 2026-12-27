//! Native move cutover. Owner requests each run in one immediate transaction.
//! The source retires its binding and schedules before it releases a signed
//! handoff. A lost SSH response can replay that handoff, never a second move.
use super::*;
use crate::messages::{Profile, Registration};
use gent_crypto::ChatMove;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    cluster: String,
    registration: Registration,
    profile: Option<Profile>,
    activity: Option<i64>,
    dates: gent_protocol::directory::MessageDates,
    volume: Vec<(i64, u64, i64)>,
    publisher: Option<String>,
    dashboard: Option<Dashboard>,
    jobs: Vec<Job>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Dashboard {
    revision: u64,
    board: Option<gent_protocol::dashboard::Board>,
    html: Option<String>,
    updated: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Job {
    pub(super) name: String,
    pub(super) prompt: String,
    pub(super) schedule: wake_schedule::Schedule,
    pub(super) action: wake_schedule::Action,
    pub(super) next_run_at: Option<i64>,
    pub(super) retry_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    snapshot: Snapshot,
    step: ChatMove,
}

impl Snapshot {
    fn digest(&self) -> Result<String> {
        Ok(hash(&serde_json::to_string(self)?))
    }
}

impl StoreSession<'_> {
    // A known handoff survives subsequent retirement of its former host.
    // A new replica must independently establish the whole chain.
    pub(super) fn verify_registration(&self, r: &Registration, node: &str) -> Result<()> {
        if r.moves.is_empty() {
            return r.verify(&self.state, node);
        }
        let known = self.chat_moves(&r.id)?;
        r.verify_after(&self.state, node, &known)
    }
    pub(super) fn chat_moves(&self, id: &str) -> Result<Vec<ChatMove>> {
        let value: Option<Vec<u8>> = self
            .db
            .prepare_cached("SELECT chain FROM chat_moves WHERE agent=?1")?
            .query_row([id], |r| r.get(0))
            .optional()?;
        Ok(value
            .map(|b| serde_json::from_slice(&b))
            .transpose()?
            .unwrap_or_default())
    }

    pub(super) fn save_moves(&self, r: &Registration) -> Result<()> {
        self.db.execute("INSERT INTO chat_moves VALUES(?1,?2) ON CONFLICT(agent) DO UPDATE SET chain=excluded.chain",
            params![r.id, serde_json::to_vec(&r.moves)?])?;
        Ok(())
    }

    pub(super) fn install_move(&self, r: &Registration, credential: &str) -> Result<()> {
        ensure!(self.db.execute("UPDATE agents SET node_id=?2,credential_hash=?3,name=?4,provider=?5,revoked=?6,last_seen=?7 WHERE id=?1 AND revoked=0",
            params![r.id,r.node,credential,r.name,r.provider,r.revoked,self.timestamp])? == 1, "registration is no longer active");
        self.db.execute(
            "UPDATE network_origins SET generation=?2 WHERE agent=?1",
            params![r.id, r.generation],
        )?;
        self.save_moves(r)?;
        self.db
            .execute("DELETE FROM dashboard_grants WHERE agent=?1", [&r.id])?;
        self.db
            .execute("DELETE FROM dashboard_sent WHERE agent=?1", [&r.id])?;
        Ok(())
    }

    fn move_snapshot(&self, id: &str) -> Result<Snapshot> {
        let r = self.registration(id)?;
        self.verify_registration(&r, self.identity.node.id())?;
        ensure!(
            !r.revoked
                && !gent_protocol::directory::service_provider(&r.provider)
                && r.generation < MAX_REGISTRATION_GENERATION - 1
                && r.moves.len() < 32,
            "select an active native chat on this node"
        );
        ensure!(
            !self
                .db
                .prepare(
                    "SELECT 1 FROM wake_job_runs WHERE agent=?1 AND state IN ('pending','claimed')"
                )?
                .exists([id])?,
            "a scheduled launch is in progress; wait for it to finish"
        );
        // Use the same visibility rules as the agent Inbox. Expired or
        // otherwise inaccessible history cannot be acknowledged by the chat.
        let mut pending = self.db.prepare(
            "SELECT payload FROM messages WHERE recipient=?1 AND acknowledged=0
             AND json_extract(payload,'$.expires_at')>?2",
        )?;
        for row in pending.query_map(params![id, self.timestamp], |row| row.get::<_, String>(0))? {
            let message: Message = serde_json::from_str(&row?)?;
            ensure!(
                !(self.deliverable(&message)? && self.relay_inbox_visible(&message)?),
                "the chat has pending messages; have it receive and acknowledge them before moving"
            );
        }
        ensure!(
            !self
                .db
                .prepare("SELECT 1 FROM dashboard_html WHERE agent=?1")?
                .exists([id])?,
            "publish the dashboard as portable HTML before moving this chat"
        );
        let dashboard = self.db.query_row("SELECT d.revision,d.body,p.html,t.updated_at FROM dashboards d
            LEFT JOIN dashboard_publications p ON p.agent=d.agent AND p.revision=d.revision
            LEFT JOIN dashboard_times t ON t.agent=d.agent AND t.revision=d.revision WHERE d.agent=?1",
            [id], |r| Ok((r.get(0)?,r.get::<_,Option<String>>(1)?,r.get(2)?,r.get(3)?))).optional()?
            .map(|(revision,body,html,updated)| -> Result<_> {
                Ok(Dashboard { revision,board:body.map(|b|serde_json::from_str(&b)).transpose()?, html,updated })
            }).transpose()?;
        let jobs = self.portable_jobs(id)?;
        Ok(Snapshot {
            cluster: self.config.cluster.id.clone(),
            registration: r,
            profile: self.profile(id)?,
            activity: self.activity(id)?,
            dates: self.message_dates(id)?,
            volume: self
                .db
                .prepare("SELECT bucket,n,latest FROM chat_volume WHERE agent=?1 ORDER BY bucket")?
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?,
            publisher: self.current_board_grant(id)?,
            dashboard,
            jobs,
        })
    }

    fn check_move_destination(&self, snapshot: &Snapshot) -> Result<()> {
        let r = &snapshot.registration;
        let local = self.identity.node.id();
        ensure!(
            snapshot.cluster == self.config.cluster.id
                && r.node != local
                && self.state.may_exchange_data(&r.node)
                && self.state.transport_host(&r.node)? == r.node
                && !r.revoked
                && !gent_protocol::directory::service_provider(&r.provider),
            "destination must be a different active native node in the same cluster"
        );
        self.verify_registration(r, &r.node)?;
        for a in self.all_agents()? {
            if a.id == r.id {
                let old = self.stored_registration(&a.id)?;
                ensure!(
                    !a.revoked
                        && old.node == r.node
                        && old.nonce == r.nonce
                        && old.legacy == r.legacy
                        && old.moves == r.moves
                        && old.generation <= r.generation,
                    "conflicting registration on destination; refresh the directory"
                );
            } else {
                ensure!(
                    a.node_id != local
                        || a.revoked
                        || a.name.to_lowercase() != r.name.to_lowercase(),
                    "destination already has another chat with this name"
                );
            }
        }
        ensure!(
            !self
                .db
                .prepare("SELECT 1 FROM wake_jobs WHERE agent=?1")?
                .exists([&r.id])?,
            "destination already has schedules for this chat"
        );
        if let Some(d) = &snapshot.dashboard {
            require_pro(self.home, &self.config, "Dashboard access")?;
            ensure!(
                !self
                    .db
                    .prepare("SELECT 1 FROM dashboards WHERE agent=?1 AND revision>?2")?
                    .exists(params![r.id, d.revision])?,
                "destination has a newer dashboard"
            );
        }
        Ok(())
    }

    fn activate_move(&mut self, release: Release, credential: &str) -> Result<Value> {
        let Release { snapshot, step } = release;
        let local = self.identity.node.id().to_owned();
        let id = snapshot.registration.id.clone();
        ensure!(
            step.to == local
                && step.from == snapshot.registration.node
                && step.snapshot == snapshot.digest()?
                && step.generation
                    == snapshot
                        .registration
                        .generation
                        .checked_add(1)
                        .context("invalid generation")?
                && credential.len() == 64
                && credential.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid chat move receipt"
        );
        let result = json!({"chat_id":id,"node_id":local,"generation":step.generation,"jobs":snapshot.jobs.len()});
        if self.chat_moves(&id)?.last() == Some(&step) {
            ensure!(
                self.registered_agent(&local, credential)?.id == id,
                "chat was already moved with another binding"
            );
            return Ok(result);
        }
        self.check_move_destination(&snapshot)?;
        let mut r = snapshot.registration.clone();
        self.import_directory_registration(&r)?;
        r.node.clone_from(&local);
        r.generation = step.generation;
        r.moves.push(step);
        self.verify_registration(&r, &local)?;
        ensure!(
            !self
                .db
                .prepare("SELECT 1 FROM moved_credentials WHERE digest=?1")?
                .exists([credential])?,
            "destination binding has already been retired"
        );
        self.install_move(&r, credential)?;
        self.apply_move_contents(snapshot)?;
        self.announce(&id)?;
        Ok(result)
    }

    fn apply_move_contents(&mut self, snapshot: Snapshot) -> Result<()> {
        let id = snapshot.registration.id;
        if let Some(at) = snapshot.activity {
            self.save_activity(&id, at)?;
        }
        if snapshot.dates.has_gent_messages {
            self.save_message_date(
                &id,
                "gent",
                snapshot.dates.last_gent_message_at.unwrap_or(0),
            )?;
        }
        if let Some(at) = snapshot.dates.last_native_message_at {
            self.save_message_date(&id, "native", at)?;
        }
        self.db
            .execute("DELETE FROM remote_volume WHERE agent=?1", [&id])?;
        self.db
            .execute("DELETE FROM chat_volume WHERE agent=?1", [&id])?;
        for (bucket, n, at) in snapshot.volume {
            self.db.execute(
                "INSERT INTO chat_volume VALUES(?1,?2,?3,?4)",
                params![id, bucket, n, at],
            )?;
        }
        if let Some(p) = snapshot.profile {
            profile::save(self.db, &id, &p)?;
        }
        if let Some(d) = snapshot.dashboard {
            self.dashboard_receive(&id, d.revision, d.board, d.html.as_deref(), d.updated)?;
        }
        if let Some(publisher) = snapshot.publisher {
            self.save_board_grant(&id, &publisher)?;
        }
        let agent = self.get_agent(&id)?;
        for job in snapshot.jobs {
            self.install_wake(
                &agent,
                &job.name,
                &job.prompt,
                &job.schedule,
                &job.action,
                Some(job.next_run_at),
            )?;
            self.db.execute(
                "UPDATE wake_jobs SET next_run_at=?3,retry_at=?4 WHERE agent=?1 AND name=?2",
                params![id, job.name, job.next_run_at, job.retry_at],
            )?;
        }
        Ok(())
    }

    // Exercise the same import and quota checks before the source retires
    // its binding. No provisional registration or scheduled work may commit.
    fn preview_move(&mut self, snapshot: Snapshot) -> Result<()> {
        self.check_move_destination(&snapshot)?;
        self.db.execute_batch("SAVEPOINT preview_move")?;
        let result = (|| {
            let r = &snapshot.registration;
            self.import_directory_registration(r)?;
            self.db.execute(
                "UPDATE agents SET node_id=?2 WHERE id=?1",
                params![r.id, self.identity.node.id()],
            )?;
            self.apply_move_contents(snapshot)
        })();
        self.db
            .execute_batch("ROLLBACK TO preview_move; RELEASE preview_move")?;
        result
    }

    pub(super) fn migrate(&mut self, action: Migration) -> Result<Value> {
        let local = self.identity.node.id().to_owned();
        self.require_local_membership()?;
        self.authorize_registration_admin(&local)?;
        match action {
            Migration::Inspect { agent, generation } => {
                let snapshot = self.move_snapshot(&agent)?;
                ensure!(
                    snapshot.registration.generation == generation,
                    "chat changed; refresh Chats before moving"
                );
                ensure!(
                    serde_json::to_vec(&snapshot)?.len() + 4096 < MAX_FRAME_BYTES / 2,
                    "registration is too large to migrate"
                );
                let credential: String = self.db.query_row(
                    "SELECT credential_hash FROM agents WHERE id=?1",
                    [agent],
                    |r| r.get(0),
                )?;
                Ok(
                    json!({"snapshot":snapshot,"digest":snapshot.digest()?,"binding_tag":wake_binding_tag(&credential)}),
                )
            }
            Migration::Check { snapshot } => {
                let snapshot: Snapshot = serde_json::from_value(snapshot)?;
                let digest = snapshot.digest()?;
                self.preview_move(snapshot)?;
                Ok(json!({"node_id":local,"digest":digest}))
            }
            Migration::Release {
                agent,
                destination,
                transfer,
                digest,
            } => {
                let snapshot = self.move_snapshot(&agent)?;
                ensure!(
                    snapshot.digest()? == digest,
                    "chat, schedules or dashboard changed during the move; source remains active"
                );
                let mut next = snapshot.registration.clone();
                let step = self.identity.node.sign_chat_move(
                    &self.state,
                    &agent,
                    &next.moves,
                    ChatMove {
                        from: local,
                        to: destination.clone(),
                        generation: next.generation + 1,
                        transfer,
                        snapshot: digest,
                        signature: vec![],
                    },
                )?;
                next.node = destination;
                next.generation = step.generation;
                next.moves.push(step.clone());
                self.verify_registration(&next, &next.node)?;
                let release = Release { snapshot, step };
                let bytes = serde_json::to_vec(&release)?;
                ensure!(
                    bytes.len() < MAX_FRAME_BYTES / 2,
                    "registration snapshot too large"
                );
                self.db.execute(
                    "INSERT INTO chat_move_releases VALUES(?1,?2,?3)",
                    params![transfer.to_string(), agent, bytes],
                )?;
                self.db.execute("INSERT INTO moved_credentials SELECT credential_hash,id FROM agents WHERE id=?1",[&agent])?;
                self.db
                    .execute("DELETE FROM wake_jobs WHERE agent=?1", [&agent])?;
                if let Some(volume) = self.local_volume(&agent)? {
                    self.accept_volume(&agent, volume)?;
                }
                self.db
                    .execute("DELETE FROM chat_volume WHERE agent=?1", [&agent])?;
                self.install_move(&next, &format!("remote:{agent}"))?;
                Ok(serde_json::to_value(release)?)
            }
            Migration::Activate {
                release,
                credential_hash,
            } => self.activate_move(serde_json::from_value(release)?, &credential_hash),
            Migration::Recover { agent, transfer } => {
                let latest = self
                    .chat_moves(&agent)?
                    .pop()
                    .context("this chat has no move history")?;
                ensure!(
                    latest.from == local && transfer.is_none_or(|id| id == latest.transfer),
                    "the latest handoff does not match this source and transfer"
                );
                let bytes: Vec<u8> = self
                    .db
                    .query_row(
                        "SELECT release FROM chat_move_releases WHERE transfer=?1 AND agent=?2",
                        params![latest.transfer.to_string(), agent],
                        |r| r.get(0),
                    )
                    .context("no pending move with this ID on this source")?;
                Ok(serde_json::from_slice(&bytes)?)
            }
            Migration::Finish { transfer } => {
                self.db.execute(
                    "DELETE FROM chat_move_releases WHERE transfer=?1",
                    [transfer.to_string()],
                )?;
                Ok(json!({"finished":true}))
            }
        }
    }
}
