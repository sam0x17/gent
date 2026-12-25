//! Deliver one banner at a time over the running GUI's private pipes.
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Destination(
    mpsc::Sender<Delivery>,
    std::sync::Arc<tokio::sync::Mutex<()>>,
);

struct Delivery {
    banner: Value,
    attempt: Uuid,
    result: oneshot::Sender<bool>,
}

pub(crate) struct Deliveries {
    inbox: mpsc::Receiver<Delivery>,
    pending: Option<(Uuid, oneshot::Sender<bool>)>,
}

pub(crate) fn channel() -> (Destination, Deliveries) {
    let (sender, inbox) = mpsc::channel(1);
    (
        Destination(sender, Default::default()),
        Deliveries {
            inbox,
            pending: None,
        },
    )
}

impl Destination {
    pub(super) async fn inbox(
        &self,
        home: &std::path::Path,
        id: Uuid,
        title: &str,
        body: String,
    ) -> Result<()> {
        if !crate::human::client::previews(home, None).unwrap_or(false) {
            return self
                .display(
                    id,
                    "Gent Inbox",
                    "Open Gent to review a new message.".into(),
                )
                .await;
        }
        ensure!(
            title.len() <= 512
                && body.len() <= 1024
                && !title.chars().chain(body.chars()).any(char::is_control),
            "invalid Inbox preview"
        );
        self.display(id, title, body).await
    }

    pub(crate) async fn display(&self, id: Uuid, title: &str, body: String) -> Result<()> {
        let _serial = self.1.lock().await;
        let (result, reply) = oneshot::channel();
        // The OS request ID is stable on retry. A late GUI reply can acknowledge
        // only its own attempt, even if another attempt is displaying the same row.
        let attempt = Uuid::new_v4();
        let banner =
            json!({"notification": {"id":id, "title":title, "body":body, "attempt":attempt}});
        self.0
            .send(Delivery {
                banner,
                attempt,
                result,
            })
            .await?;
        ensure!(
            tokio::time::timeout(
                Duration::from_secs(if cfg!(target_os = "macos") { 135 } else { 8 }),
                reply
            )
            .await??,
            "Desktop did not accept the notification"
        );
        Ok(())
    }
}

impl Deliveries {
    pub(crate) async fn next(&mut self) -> Value {
        loop {
            // The supervisor owns the sender for its entire lifetime.
            let delivery = self.inbox.recv().await.expect("desktop watch is running");
            if !delivery.result.is_closed() {
                self.pending = Some((delivery.attempt, delivery.result));
                return delivery.banner;
            }
        }
    }

    pub(crate) fn receive(&mut self, line: &str) -> bool {
        #[derive(Deserialize)]
        #[serde(tag = "op", rename_all = "snake_case")]
        enum Reply {
            NotificationResult { attempt: Uuid, accepted: bool },
        }
        let Ok(Reply::NotificationResult { attempt, accepted }) = serde_json::from_str(line) else {
            return false;
        };
        if let Some((_, result)) = self.pending.take_if(|(expected, _)| *expected == attempt) {
            let _ = result.send(accepted);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn inbox_previews_honor_privacy_and_keep_the_same_notification_id() {
        let home = tempfile::tempdir().unwrap();
        let (destination, mut deliveries) = channel();
        for enabled in [true, false] {
            crate::human::client::previews(home.path(), Some(enabled)).unwrap();
            let id = Uuid::new_v4();
            let (result, ()) = tokio::join!(
                destination.inbox(
                    home.path(),
                    id,
                    "Builder · Needs input",
                    "Ready to ship?".into()
                ),
                async {
                    let frame = deliveries.next().await;
                    let banner = &frame["notification"];
                    assert_eq!(banner["id"], id.to_string());
                    if enabled {
                        assert_eq!(banner["title"], "Builder · Needs input");
                        assert_eq!(banner["body"], "Ready to ship?");
                    } else {
                        assert_eq!(banner["title"], "Gent Inbox");
                        assert!(!frame.to_string().contains("Builder"));
                        assert!(!frame.to_string().contains("Ready to ship?"));
                    }
                    assert!(deliveries.receive(&json!({"op":"notification_result","attempt":banner["attempt"],"accepted":true}).to_string()));
                }
            );
            result.unwrap();
        }
    }
}
