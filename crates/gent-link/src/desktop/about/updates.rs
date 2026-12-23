//! Update the local installation using the same verified release path as the CLI.
use crate::{build_info, update};
use anyhow::{Context, Result, bail, ensure};
use gent_protocol::ReleaseChannel;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::desktop) enum Request {
    CheckUpdate,
    InstallUpdate {
        channel: ReleaseChannel,
        commit: String,
    },
}

impl Request {
    pub(in crate::desktop) async fn respond(self, home: &Path) -> Value {
        let mut reply = self
            .run(home)
            .await
            .unwrap_or_else(|error| json!({"error":format!("{error:#}")}));
        reply["page"] = json!("desktop_update");
        reply
    }

    async fn run(self, home: &Path) -> Result<Value> {
        match self {
            Self::CheckUpdate => {
                let (result, managed) = update::desktop_check(home).await?;
                checked(&result, managed)
            }
            Self::InstallUpdate { channel, commit } => {
                let result = update::desktop_install(home, channel, &commit).await?;
                installed(&result)
            }
        }
    }
}

fn current(channel: ReleaseChannel, commit: &str) -> String {
    let desktop = build_info::current();
    if desktop.commit != commit || desktop.dirty {
        format!(
            "The current {channel} release is installed. Quit and reopen Gent Desktop to use it."
        )
    } else {
        format!("You’re running the current {channel} release.")
    }
}

fn checked(result: &Value, managed: bool) -> Result<Value> {
    let channel: ReleaseChannel = serde_json::from_value(result["channel"].clone())?;
    let commit = result["blessed_commit"]
        .as_str()
        .filter(|s| build_info::valid_commit(s))
        .context("Invalid release revision.")?;
    if !result["update_available"]
        .as_bool()
        .context("Missing release comparison.")?
    {
        return Ok(json!({"notice": current(channel, commit)}));
    }
    let label = format!("Update available · {channel} {}", &commit[..12]);
    if !managed {
        return Ok(
            json!({"notice":format!("{label}. This copy is outside the managed Cargo installation. Update it using its original installer.")}),
        );
    }
    Ok(json!({"notice":label, "offer":{"channel":channel, "commit":commit}}))
}

fn installed(result: &Value) -> Result<Value> {
    let notice = match result["state"].as_str() {
        Some("updated") => {
            let commit = result["commit"]
                .as_str()
                .context("Missing installed revision.")?;
            ensure!(
                build_info::valid_commit(commit),
                "Invalid installed revision."
            );
            format!(
                "Installed {}. Quit and reopen Gent Desktop to use the update.",
                &commit[..12]
            )
        }
        Some("current") => current(
            serde_json::from_value(result["channel"].clone())?,
            result["installed"]["commit"]
                .as_str()
                .context("Missing installed revision.")?,
        ),
        Some("already_running") => {
            "Another update is running. Check again when it finishes.".into()
        }
        Some("awaiting_activation") => format!(
            "An update is waiting for activation. {}",
            result["next"].as_str().unwrap_or_default()
        ),
        Some("restart_for_channel") => {
            "The release is installed. Restart the daemon from Nodes to activate it.".into()
        }
        Some("release_changed") => {
            bail!("The release or channel changed. Check for updates again.")
        }
        _ => bail!("Could not confirm installation. Check for updates again."),
    };
    Ok(json!({"notice":notice}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_managed_available_release_offers_an_install() {
        let commit = "a".repeat(40);
        let mut result = json!({"channel":"beta","blessed_commit":commit,"update_available":true});
        let offer = checked(&result, true).unwrap();
        assert_eq!(offer["offer"], json!({"channel":"beta","commit":commit}));
        assert!(
            offer["notice"]
                .as_str()
                .unwrap()
                .contains("beta aaaaaaaaaaaa")
        );
        let unmanaged = checked(&result, false).unwrap();
        assert!(unmanaged["offer"].is_null());
        assert!(
            unmanaged["notice"]
                .as_str()
                .unwrap()
                .contains("original installer")
        );
        result["update_available"] = false.into();
        assert!(checked(&result, true).unwrap()["offer"].is_null());
        result["blessed_commit"] = "invalid".into();
        assert!(checked(&result, true).is_err());
    }

    #[tokio::test]
    async fn desktop_install_accepts_only_a_channel_and_full_checked_revision() {
        let home = tempfile::tempdir().unwrap();
        for bad in [
            json!({"op":"install_update","channel":"stable"}),
            json!({"op":"install_update","channel":"main","commit":"b".repeat(40)}),
            json!({"op":"install_update","channel":"beta","commit":"b".repeat(40),"repository":"other"}),
        ] {
            assert!(serde_json::from_value::<Request>(bad).is_err());
        }
        let request: Request = serde_json::from_value(
            json!({"op":"install_update","channel":"stable","commit":"bad"}),
        )
        .unwrap();
        let result = request.respond(home.path()).await;
        assert_eq!(result["page"], "desktop_update");
        assert_eq!(result["error"], "Invalid update revision.");
    }

    #[test]
    fn desktop_distinguishes_installed_pending_and_stale_results() {
        let result = installed(&json!({"state":"updated", "commit":"b".repeat(40)})).unwrap();
        assert!(
            result["notice"]
                .as_str()
                .unwrap()
                .contains("Quit and reopen")
        );
        let result =
            installed(&json!({"state":"awaiting_activation","next":"Check the daemon."})).unwrap();
        assert!(
            result["notice"]
                .as_str()
                .unwrap()
                .ends_with("Check the daemon.")
        );
        for state in ["release_changed", "failed", "unknown"] {
            assert!(installed(&json!({"state":state})).is_err());
        }
    }
}
