//! The timer creates a durable occurrence. The provider supervisor must win
//! its one claim before it can start a fresh native chat.
use super::*;
use uuid::Uuid;

const RETRY_SECONDS: i64 = 60;

impl StoreSession<'_> {
    pub(super) fn queue_wake_spawn(&self, agent: &str, name: &str, due: i64) -> Result<()> {
        self.db.execute("INSERT INTO wake_job_runs(agent,name,id,scheduled_at,state)
            VALUES(?1,?2,?3,?4,'pending') ON CONFLICT(agent,name) DO UPDATE SET
            id=excluded.id,scheduled_at=excluded.scheduled_at,state='pending',child_id=NULL,error=NULL,retry_at=NULL
            WHERE wake_job_runs.state IN ('started','failed')",params![agent,name,Uuid::now_v7().to_string(),due])?;
        Ok(())
    }

    pub(in crate::store) fn wake_spawn_pending(&self, after: Option<&str>) -> Result<Value> {
        self.require_local_membership()?;
        let mut stmt=self.db.prepare("SELECT r.id,r.agent,r.name,j.prompt,json_extract(j.action,'$.context'),a.provider,a.credential_hash,r.error
            FROM wake_job_runs r JOIN wake_jobs j USING(agent,name) JOIN agents a ON r.agent=a.id
            WHERE a.revoked=0 AND a.node_id=?1 AND r.state='pending' AND r.id>?2
            AND (r.retry_at IS NULL OR r.retry_at<=?3) ORDER BY r.id LIMIT 17")?;
        let mut runs=stmt.query_map(params![self.identity.node.id(),after.unwrap_or(""),self.timestamp],|row|
            Ok(json!({"id":row.get::<_,String>(0)?,"agent":row.get::<_,String>(1)?,"name":row.get::<_,String>(2)?,
                "prompt":row.get::<_,String>(3)?,"context":row.get::<_,String>(4)?,"provider":row.get::<_,String>(5)?,"binding_tag":wake_binding_tag(&row.get::<_,String>(6)?),"error":row.get::<_,Option<String>>(7)?})))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let more = runs.len() > 16;
        runs.truncate(16);
        let next = more.then(|| runs.last().expect("full page")["id"].clone());
        Ok(json!({"runs":runs,"next":next}))
    }

    pub(in crate::store) fn wake_spawn_deferred(&self, id: Uuid, error: &str) -> Result<Value> {
        self.require_local_membership()?;
        check_error(error)?;
        let retry_at = self.timestamp.saturating_add(RETRY_SECONDS);
        let updated = self.db.execute(
            "UPDATE wake_job_runs SET error=?2,retry_at=?3 WHERE id=?1 AND state='pending'
             AND (retry_at IS NULL OR retry_at<=?4)",
            params![id.to_string(), error, retry_at, self.timestamp],
        )?;
        Ok(json!({"recorded":updated==1,"retry_at":(updated==1).then_some(retry_at)}))
    }

    pub(in crate::store) fn wake_spawn_claim(&mut self, id: Uuid) -> Result<Value> {
        self.require_local_membership()?;
        let id = id.to_string();
        let agent = self
            .db
            .query_row(
                "SELECT agent FROM wake_job_runs WHERE id=?1 AND state='pending'
                 AND (retry_at IS NULL OR retry_at<=?2)",
                params![id, self.timestamp],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        let Some(agent) = agent else {
            return Ok(json!({"claimed":false}));
        };
        let recipient = self.get_agent(&agent)?;
        let sender =
            self.service_agent("wake_scheduler_credential", "Gent Scheduler", "scheduler")?;
        ensure!(
            recipient.node_id == self.identity.node.id()
                && self.config.policy.can_open(&sender, &recipient),
            UNAVAILABLE
        );
        self.check_wake_budget(&recipient.id)?;
        // Budget survives job replacement/cancellation and is spent in the same
        // transaction as the grant. The hour of retained claims is bounded by
        // the shared node-wide dispatch budget.
        self.db.execute(
            "DELETE FROM wake_spawn_budget WHERE claimed_at<=?1",
            [self.timestamp - 3600],
        )?;
        self.db.execute(
            "INSERT INTO wake_spawn_budget VALUES(?1,?2,?3)",
            params![id, recipient.id, self.timestamp],
        )?;
        let changed = self.db.execute(
            "UPDATE wake_job_runs SET state='claimed',error=NULL,retry_at=NULL WHERE id=?1 AND state='pending'",
            [id],
        )?;
        Ok(json!({"claimed":changed==1}))
    }

    pub(in crate::store) fn wake_spawn_result(
        &self,
        id: Uuid,
        child_id: Option<String>,
        error: Option<String>,
    ) -> Result<Value> {
        self.require_local_membership()?;
        ensure!(
            child_id.is_some() != error.is_some(),
            "supply exactly one child ID or failure"
        );
        if let Some(child) = &child_id {
            Uuid::parse_str(child).context("invalid native child ID")?;
        }
        if let Some(reason) = &error {
            check_error(reason)?;
        }
        let state = if child_id.is_some() {
            "started"
        } else {
            "failed"
        };
        let recorded = self.db.execute(
            "UPDATE wake_job_runs SET state=?2,child_id=?3,error=?4 WHERE id=?1
            AND (state='claimed' OR (state=?2 AND child_id IS ?3 AND error IS ?4))",
            params![id.to_string(), state, child_id, error],
        )?;
        if recorded == 1 {
            return Ok(json!({"recorded":true}));
        }
        let exists = self
            .db
            .prepare("SELECT 1 FROM wake_job_runs WHERE id=?1")?
            .exists([id.to_string()])?;
        Ok(json!({"recorded":false,"gone":!exists}))
    }
}

fn check_error(reason: &str) -> Result<()> {
    ensure!(
        !reason.trim().is_empty() && reason.len() <= 512 && !reason.chars().any(char::is_control),
        "invalid scheduled launch failure"
    );
    Ok(())
}
