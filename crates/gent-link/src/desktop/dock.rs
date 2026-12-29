//! The Dock stays live while AppKit has hidden the window and WebKit has
//! suspended its timers. Only a count crosses the presenter pipe.
use super::write_frame;
use crate::human;
use anyhow::{Context, Result, ensure};
use gent_protocol::inbox::Action;
use serde::Deserialize;
use std::{path::Path, time::Duration};
use tokio::{io::AsyncWrite, sync::Mutex, time};

#[derive(Deserialize, PartialEq, Eq)]
struct Revision {
    inbox: String,
    revision: u64,
    #[serde(default)]
    handling_revision: u64,
}

#[derive(Deserialize)]
struct Overview {
    inbox: String,
    pending: u64,
    unread: u64,
}

impl Overview {
    fn count(&self, key: &Revision) -> Result<u64> {
        ensure!(key.inbox == self.inbox, "Inbox changed");
        // Match the Inbox rail. An unanswered question can also be unread.
        Ok(if self.pending > 0 {
            self.pending
        } else {
            self.unread
        })
    }
}

async fn sample(home: &Path, last: &mut Option<Revision>) -> Result<Option<u64>> {
    let key: Revision = serde_json::from_value(human::call(home, Action::Revision).await?)?;
    if last.as_ref() == Some(&key) {
        return Ok(None);
    }
    let totals: Overview = serde_json::from_value(human::call(home, Action::Overview).await?)?;
    let count = totals.count(&key)?;
    *last = Some(key);
    Ok(Some(count))
}

pub(super) async fn watch(
    home: &Path,
    input: &Mutex<impl AsyncWrite + Unpin>,
    changed: &tokio::sync::Notify,
) -> Result<()> {
    let mut timer = time::interval(Duration::from_secs(3));
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut last = None;
    let mut shown = None;
    let mut refresh = time::Instant::now() + Duration::from_secs(30);
    loop {
        tokio::select! {
            _ = timer.tick() => {}
            _ = changed.notified() => {}
        }
        // Notification permissions can change while hidden. Reassert the
        // current count after wake and account for time-based expirations.
        if time::Instant::now() >= refresh {
            last = None;
            shown = None;
            refresh = time::Instant::now() + Duration::from_secs(30);
        }
        let count = match sample(home, &mut last).await {
            Ok(None) => continue,
            Ok(Some(count)) => count,
            Err(_) => {
                // Drop stale counts on lost access. Recheck even if the
                // restored account has the same revision as before.
                last = None;
                0
            }
        };
        if shown != Some(count) {
            let frame = format!("{{\"dock_badge\":{count}}}\n");
            if !write_frame(input, frame.as_bytes())
                .await
                .context("updating Dock badge")?
            {
                return Ok(());
            }
            shown = Some(count);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gent_protocol::{OwnerOp, Request, Response};
    use serde_json::json;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UnixListener,
    };

    #[tokio::test]
    async fn hidden_window_samples_only_on_changes_and_rechecks_a_new_inbox() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("profile");
        gent_daemon::config::initialize(&home, "fixture")?;
        let listener = UnixListener::bind(home.join("daemon.sock"))?;
        let server = tokio::spawn(async move {
            for (revision, value) in [
                (true, json!({"inbox":"a","revision":1})),
                (false, json!({"inbox":"a","pending":1,"unread":2})),
                (true, json!({"inbox":"a","revision":1})),
                (
                    true,
                    json!({"inbox":"a","revision":1,"handling_revision":1}),
                ),
                (false, json!({"inbox":"a","pending":0,"unread":2})),
                (
                    true,
                    json!({"inbox":"a","revision":2,"handling_revision":1}),
                ),
                (false, json!({"inbox":"a","pending":0,"unread":2})),
                (true, json!({"inbox":"b","revision":2})),
                (false, json!({"inbox":"b","pending":0,"unread":0})),
            ] {
                let mut reader = BufReader::new(listener.accept().await.unwrap().0);
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                let Request::Owner {
                    action: OwnerOp::HumanInbox { action },
                    ..
                } = serde_json::from_str(&line).unwrap()
                else {
                    panic!("expected owner Inbox operation")
                };
                assert!(matches!(
                    (revision, *action),
                    (true, Action::Revision) | (false, Action::Overview)
                ));
                let reply = serde_json::to_string(&Response::Ok(value)).unwrap() + "\n";
                reader.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let mut last = None;
        for expected in [Some(1), None, Some(2), Some(2), Some(0)] {
            assert_eq!(sample(&home, &mut last).await?, expected);
        }
        server.await?;
        Ok(())
    }

    #[test]
    fn badge_follows_the_inbox_across_read_reply_and_account_changes() {
        let key = Revision {
            inbox: "a".into(),
            revision: 42,
            handling_revision: 0,
        };
        let mut totals = Overview {
            inbox: "a".into(),
            pending: 2,
            unread: 5,
        };
        assert_eq!(totals.count(&key).unwrap(), 2);
        totals.unread = 3;
        assert_eq!(totals.count(&key).unwrap(), 2);
        totals.pending = 0;
        assert_eq!(totals.count(&key).unwrap(), 3);
        totals.unread = 0;
        assert_eq!(totals.count(&key).unwrap(), 0);
        totals.inbox = "b".into();
        assert!(totals.count(&key).is_err());
    }
}
