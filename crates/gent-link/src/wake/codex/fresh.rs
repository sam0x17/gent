//! Read the authenticated parent's working context, then submit to a separate thread.
mod policy;
use super::*;
use crate::integration::{scheduled_spawn::Launch, wake::valid_thread};
use uuid::Uuid;

#[derive(Debug)]
pub(super) struct InvalidRequest;
impl std::fmt::Display for InvalidRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Codex refused operation")
    }
}
impl std::error::Error for InvalidRequest {}

pub(crate) struct Chat {
    host: Host,
    parent: String,
    start: Value,
    caps: policy::Caps,
}

impl Chat {
    pub(crate) async fn prepare(socket: &Path, parent: String) -> Result<Self> {
        let mut host = Host::connect(socket).await?;
        let value = host
            .rpc(
                "thread/read",
                json!({"threadId":parent,"includeTurns":false}),
            )
            .await?;
        let thread = &value["thread"];
        ensure!(thread["id"] == parent, "native parent changed");
        let cwd = Path::new(
            thread["cwd"]
                .as_str()
                .context("missing native working directory")?,
        );
        ensure!(
            cwd.is_absolute() && cwd.is_dir(),
            "native working directory unavailable"
        );
        let provider = thread["modelProvider"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("missing native provider")?;
        let mut start = json!({"cwd":cwd,"modelProvider":provider});
        if let Some(model) = thread["model"].as_str() {
            start["model"] = json!(model);
        }
        // Preserve a loaded thread's environment selection, including an
        // explicitly empty selection. Older hosts supply only the native cwd.
        if let Some(environments) = thread["environments"].as_array() {
            start["environments"] = json!(environments);
        }
        let caps = policy::Caps::read(thread, &parent, cwd)?;
        Ok(Self {
            caps,
            host,
            parent,
            start,
        })
    }

    pub(crate) async fn launch(mut self, occurrence: Uuid, prompt: &str) -> Result<Launch> {
        let started = match self.host.rpc("thread/start", self.start.clone()).await {
            Err(error) if error.is::<InvalidRequest>() => {
                return Ok(Launch::Failed("Codex declined native thread creation."));
            }
            result => result?,
        };
        let thread = &started["thread"];
        ensure!(
            thread["cwd"] == self.start["cwd"]
                && thread["modelProvider"] == self.start["modelProvider"]
                && thread["turns"].as_array().is_some_and(Vec::is_empty)
                && thread["parentThreadId"].is_null()
                && thread["forkedFromId"].is_null(),
            "native host did not confirm a fresh thread in the selected workspace"
        );
        let child = started["thread"]["id"]
            .as_str()
            .filter(|id| valid_thread(id) && *id != self.parent)
            .context("native child identity unconfirmed")?;
        let Ok(mut params) = self.caps.turn(&started) else {
            return Ok(Launch::Failed(
                "Native child permissions could not preserve the parent restrictions.",
            ));
        };
        params["threadId"] = json!(child);
        params["clientUserMessageId"] = json!(occurrence);
        params["input"] = json!([{"type":"text","text":prompt}]);
        match self.host.rpc("turn/start", params).await {
            Err(error) if error.is::<InvalidRequest>() => {
                return Ok(Launch::Failed("Codex declined the first native turn."));
            }
            result => {
                let reply = result?;
                ensure!(
                    reply["turn"]["id"].as_str().is_some_and(valid_thread),
                    "native turn unconfirmed"
                );
            }
        }
        Ok(Launch::Started(child.into()))
    }
}
