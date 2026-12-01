//! When a native chat asks Gent to deliver a scheduled prompt.
use serde::{Deserialize, Serialize};

pub const MAX_EXPRESSION_BYTES: usize = 512;
pub const MAX_TIMEZONE_BYTES: usize = 128;
pub const MAX_TIMESTAMP_BYTES: usize = 128;
pub const MAX_CONTEXT_BYTES: usize = 16_384;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    #[default]
    #[serde(deserialize_with = "no_action_fields")]
    WakeChat,
    NewChat {
        #[serde(default)]
        context: String,
    },
}

// Serde's internally tagged unit variant otherwise discards extra fields.
fn no_action_fields<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct NoFields {}
    NoFields::deserialize(d).map(|_| ())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Schedule {
    Once {
        at: String,
    },
    Interval {
        #[serde(default = "default_seconds")]
        seconds: u64,
    },
    Cron {
        expression: String,
        #[serde(default = "utc")]
        timezone: String,
    },
}

fn default_seconds() -> u64 {
    1800
}

fn utc() -> String {
    "UTC".into()
}

impl Default for Schedule {
    fn default() -> Self {
        Self::Interval {
            seconds: default_seconds(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentOp;
    use serde_json::json;

    #[test]
    fn defaults_preserve_the_same_schedule_on_retry() {
        let mut op =
            json!({"op":"wake_schedule", "name":"board", "prompt":"Refresh the dashboard."});
        for schedule in [
            None,
            Some(json!({"kind":"interval"})),
            Some(json!({"kind":"interval","seconds":1800})),
        ] {
            if let Some(schedule) = schedule {
                op["schedule"] = schedule;
            }
            let AgentOp::WakeSchedule {
                schedule, action, ..
            } = serde_json::from_value(op.clone()).unwrap()
            else {
                panic!()
            };
            assert_eq!(schedule, Schedule::Interval { seconds: 1800 });
            assert_eq!(action, Action::WakeChat);
        }
        let cron: Schedule =
            serde_json::from_value(json!({"kind":"cron","expression":"@daily"})).unwrap();
        assert_eq!(
            cron,
            Schedule::Cron {
                expression: "@daily".into(),
                timezone: "UTC".into()
            }
        );
    }

    #[test]
    fn fresh_chat_takes_only_saved_context() {
        let empty = Action::NewChat {
            context: String::new(),
        };
        assert_eq!(
            serde_json::from_value::<Action>(json!({"kind":"new_chat"})).unwrap(),
            empty
        );
        let action = json!({"kind":"new_chat","context":"Compare yesterday's readings."});
        let decoded: Action = serde_json::from_value(action.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), action);
        for extra in ["executable", "path", "provider", "parent_chat"] {
            let mut invalid = action.clone();
            invalid[extra] = json!("unexpected");
            assert!(serde_json::from_value::<Action>(invalid).is_err());
        }
        assert!(serde_json::from_value::<Action>(json!({"kind":"webhook"})).is_err());
        assert!(
            serde_json::from_value::<Action>(json!({"kind":"wake_chat","context":"discarded?"}))
                .is_err()
        );
        let ordinary: Action = serde_json::from_value(json!({"kind":"wake_chat"})).unwrap();
        assert_eq!(ordinary, Action::WakeChat);
    }

    #[test]
    fn rejects_mixed_or_incomplete_schedule_arguments() {
        for invalid in [
            json!({}),
            json!({"kind":"once"}),
            json!({"kind":"cron","timezone":"UTC"}),
            json!({"kind":"interval","seconds":0.5}),
            json!({"kind":"interval","at":"@daily"}),
            json!({"kind":"cron","expression":"@daily","seconds":30}),
        ] {
            assert!(serde_json::from_value::<Schedule>(invalid).is_err());
        }
    }
}
