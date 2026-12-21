//! Only the trusted main window can submit this operation. Keep the relay's
//! connection identifier and local paths out of the presenter.
use anyhow::Result;
use gent_daemon::machine;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    MachineChoice,
    MachineAnswer { prompt: uuid::Uuid, answer: String },
}

impl Request {
    fn execute(self, home: &Path) -> Result<Value> {
        let ask = matches!(self, Self::MachineChoice);
        let mut value = json!({"page":"machine","ask":ask});
        if let Self::MachineAnswer { prompt, answer } = self {
            value["activating"] = machine::answer(home, prompt, &answer)?.into();
        }
        if let Some(choice) = machine::paused(home)? {
            value["choice"] = json!({"name":choice.name,"prompt":choice.prompt,"mode":choice.mode});
        }
        Ok(value)
    }

    pub(super) fn respond(self, home: &Path) -> Value {
        self.execute(home).unwrap_or_else(|_|json!({"page":"machine","error":"Unable to confirm this machine. Open Settings and try again."}))
    }
}
