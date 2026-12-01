//! The desktop owner manages jobs on the native node that owns the chat.
use super::*;

impl StoreSession<'_> {
    fn trigger_owner(&self, agent: &str) -> Result<Agent> {
        self.require_local_membership()?;
        let owner = self.get_agent(agent)?;
        ensure!(
            !owner.revoked && owner.node_id == self.identity.node.id(),
            "trigger owner unavailable on this native node"
        );
        Ok(owner)
    }

    pub(in crate::store) fn set_wake_trigger(
        &mut self,
        agent: &str,
        name: &str,
        prompt: &str,
        schedule: &Schedule,
        action: &Action,
    ) -> Result<Value> {
        let who = self.trigger_owner(agent)?;
        self.schedule_wake(&who, name, prompt, schedule, action)
    }

    pub(in crate::store) fn remove_wake_trigger(&self, agent: &str, name: &str) -> Result<Value> {
        let who = self.trigger_owner(agent)?;
        self.unschedule_wake(&who, name)
    }

    pub(in crate::store) fn wake_triggers(&self, after: Option<&str>) -> Result<Value> {
        self.require_local_membership()?;
        let (agent, name) = match after {
            None => ("", ""),
            Some(cursor) => cursor
                .split_once('/')
                .context("invalid trigger page cursor")?,
        };
        let sql = format!(
            "{JOB_SELECT} WHERE a.node_id=?1 AND a.revoked=0
            AND (j.agent,j.name)>(?2,?3) ORDER BY j.agent,j.name LIMIT 33"
        );
        let mut stmt = self.db.prepare(&sql)?;
        let mut rows = stmt.query(params![self.identity.node.id(), agent, name])?;
        let mut jobs = vec![];
        let mut size = 0;
        let mut last = None;
        while let Some(row) = rows.next()? {
            let job = Job::read(row)?;
            let agent: String = row.get(8)?;
            let cursor = format!("{agent}/{}", job.name);
            let mut value = serde_json::to_value(&job)?;
            value["agent"] = agent.into();
            value["chat"] = row.get::<_, String>(9)?.into();
            value["provider"] = row.get::<_, String>(10)?.into();
            size += serde_json::to_vec(&value)?.len();
            if jobs.len() == 32 || (size > 150 * 1024 && !jobs.is_empty()) {
                return Ok(json!({"jobs":jobs,"next":last}));
            }
            jobs.push(value);
            last = Some(cursor);
        }
        Ok(json!({"jobs":jobs,"next":null}))
    }
}
