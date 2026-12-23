//! Resolve and build a release while holding the installation's writer lock.
use super::{
    eligible,
    install::{self, Installation, Source, Status},
    now,
    release::{self, ReleaseRef},
};
use anyhow::{Result, ensure};
use gent_daemon::config;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Trigger<'a> {
    Manual,
    Desktop {
        channel: gent_protocol::ReleaseChannel,
        commit: &'a str,
    },
    Scheduled,
    ChannelChange,
}

pub(super) async fn apply(
    home: &Path,
    installation: &Installation,
    trigger: Trigger<'_>,
) -> Result<Value> {
    // Only the CLI waits on a busy writer. Desktop shows the existing job's progress.
    let Some(lock) = super::coordination::acquire(installation, trigger != Trigger::Manual).await?
    else {
        return Ok(json!({"state":"already_running"}));
    };
    let mut status = installation.status()?;
    let mut built_revisions = None;
    let result = run(
        home,
        installation,
        trigger,
        &mut status,
        &mut built_revisions,
    )
    .await;
    if let Err(error) = &result {
        status.phase = "failed".into();
        status.error = Some(error.to_string());
        let _ = installation.write("status.json", &status);
    }
    super::retention::enforce(home, installation, lock, built_revisions).await;
    result
}

async fn run(
    home: &Path,
    installation: &Installation,
    trigger: Trigger<'_>,
    status: &mut Status,
    built_revisions: &mut Option<[String; 2]>,
) -> Result<Value> {
    if let Some(pending) = installation.pending()? {
        let same_home = pending.home == home.canonicalize()?;
        if same_home
            && !pending.starting
            && install::hash(&installation.binary)? == pending.old_hash
        {
            installation.interrupted_publication(&pending)?;
            *status = installation.status()?;
        } else {
            let next = if !same_home {
                "The pending update belongs to another Gent home; inspect gent update status --json."
            } else if pending.starting {
                "The new daemon has not acknowledged readiness; inspect gent daemon status before restarting."
            } else {
                "If this persists, run gent daemon restart, then gent update."
            };
            return Ok(
                json!({"state":"awaiting_activation","commit":pending.new.commit,"next":next}),
            );
        }
    }
    let channel = ReleaseRef::current(home)?;
    let transition = installation.applied_channel(home)? != channel.channel;
    let automatic = matches!(trigger, Trigger::Scheduled | Trigger::ChannelChange);
    if !transition {
        match trigger {
            Trigger::ChannelChange => return Ok(json!({"state":"channel_applied"})),
            Trigger::Scheduled if !config::load(home)?.updates()?.enabled => {
                return Ok(json!({"state":"disabled"}));
            }
            _ => {}
        }
    }
    let version = install::version(&installation.binary).await?;
    let installed = version.build;
    if automatic && !eligible(&installed) {
        return Ok(json!({"state":"development_build","installed":installed}));
    }
    let expected_old = install::hash(&installation.binary)?;
    let progress = crate::ui::Progress::start(&format!("Checking GitHub {}", channel.channel));
    let release = channel.resolve().await?;
    let resolution = &release.resolution;
    let blessed = resolution.blessed_commit.clone();
    // The button can outlive the check. Its values can veto a new release,
    // but only the selected channel's live resolution can choose what to build.
    if let Trigger::Desktop {
        channel: checked,
        commit,
    } = trigger
        && (checked != channel.channel || commit != blessed)
    {
        return Ok(json!({"state":"release_changed"}));
    }
    if let Err(error) = installation.write("last-resolution.json", resolution) {
        eprintln!("Gent could not save the last Git resolution: {error}");
    }
    drop(progress);
    status.last_checked = Some(now());
    status.blessed_commit = Some(blessed.clone());
    // A new tip ends suppression of a failed revision, including a move
    // back to the already installed build.
    if status.failed_commit.as_deref() != Some(&blessed) {
        status.failed_commit = None;
    }
    if resolution.matches_build(&installed, version.bootstrap_commit.as_deref())
        && (!transition || eligible(&installed))
    {
        if transition {
            ensure!(
                channel.resolve().await?.resolution == *resolution,
                "release resolution changed during the channel switch"
            );
            ensure!(
                ReleaseRef::current(home)? == channel
                    && install::hash(&installation.binary)? == expected_old,
                "channel or installation changed during the check; retry for the selected release"
            );
            // A manual installation may already have put this commit on disk
            // while the daemon still serves the previous build. Leave the
            // switch unacknowledged until the selected process is running.
            let running_matches = if automatic {
                installed == crate::build_info::current()
            } else {
                crate::owner(home, gent_protocol::OwnerOp::Status)
                    .await
                    .is_ok_and(|daemon| daemon["build"] == json!(installed))
            };
            if !running_matches {
                status.phase = "awaiting_activation".into();
                status.error = None;
                installation.write("status.json", status)?;
                return Ok(
                    json!({"state":"restart_for_channel","channel":channel.channel,
                    "commit":blessed,"activation":"The selected release is on disk. The daemon will confirm the channel when it is running that build."}),
                );
            }
            installation.confirm_channel(home, channel.channel)?;
        }
        status.phase = "current".into();
        status.error = None;
        installation.write("status.json", &status)?;
        return Ok(
            json!({"state":"current","channel":channel.channel,"release_ref":channel.reference,"resolved_ref":resolution.resolved_ref,"advertised_commit":resolution.advertised_commit,"installed":installed}),
        );
    }
    if automatic && status.failed_commit.as_deref() == Some(&blessed) {
        status.phase = "rolled_back".into();
        installation.write("status.json", &status)?;
        return Ok(
            json!({"state":"rolled_back","channel":channel.channel,"release_ref":channel.reference,"resolved_ref":resolution.resolved_ref,"advertised_commit":resolution.advertised_commit,"commit":blessed,"next":"Run gent update install to retry this revision explicitly."}),
        );
    }
    status.phase = "building".into();
    status.error = None;
    installation.write("status.json", &status)?;
    let stage = super::staging::Stage::create(&installation.directory)?;
    let progress = crate::ui::Progress::start(&format!(
        "Building {} release; daemon remains available",
        channel.channel
    ));
    let candidate = release::stage(
        &release,
        &stage,
        &installation.directory.join("target"),
        &installed.commit,
        &installation.directory.join("build.log"),
    )
    .await?;
    status.phase = "verifying".into();
    installation.write("status.json", status)?;
    let candidate_version = install::version(&candidate).await?;
    let new = candidate_version.build;
    ensure!(
        eligible(&new)
            && resolution.matches_build(&new, candidate_version.bootstrap_commit.as_deref()),
        "built binary does not match the selected revision and platform"
    );
    if channel == release::STABLE && crate::build_info::bootstrap_commit().is_some() {
        // Retained beta history survives a return to Stable. Verify any new
        // Stable candidate against the local channel before publishing it.
        let bytes = super::process::capture(
            tokio::process::Command::new(&candidate)
                .arg("--home")
                .arg(home)
                .args(["--json", "cluster", "channel", "get"]),
            1024,
            std::time::Duration::from_secs(10),
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!("stable candidate cannot read this node's signed release channel")
        })?;
        ensure!(
            serde_json::from_slice::<Value>(&bytes)?["channel"] == "stable",
            "stable candidate does not confirm the selected release channel"
        );
    }
    *built_revisions = Some([installed.commit.clone(), blessed.clone()]);
    ensure!(
        channel.resolve().await?.resolution == *resolution,
        "{} changed during the build; retry for the current release",
        channel.reference
    );
    if automatic && !transition && !config::load(home)?.updates()?.enabled {
        status.phase = "disabled".into();
        installation.write("status.json", &status)?;
        return Ok(json!({"state":"disabled","installation_preserved":true}));
    }
    drop(progress);
    let _progress = crate::ui::Progress::start("Installing verified release");
    ensure!(
        ReleaseRef::current(home)? == channel,
        "release channel changed during the build; retry for the selected channel"
    );
    status.phase = "installing".into();
    installation.write("status.json", status)?;
    installation.publish(
        home,
        installed,
        new,
        &candidate,
        &expected_old,
        Source {
            channel: channel.channel,
            automatic,
        },
    )?;
    status.phase = "awaiting_activation".into();
    status.failed_commit = None;
    installation.write("status.json", &status)?;
    Ok(
        json!({"state":"updated","channel":channel.channel,"release_ref":channel.reference,"resolved_ref":resolution.resolved_ref,"advertised_commit":resolution.advertised_commit,"commit":blessed,"activation":"The running Gent daemon will restart itself after draining accepted requests. Active chats stay open."}),
    )
}
