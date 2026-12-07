//! Repair negotiation runs independently of the fenced application streams.
//! Each response is verified against the exact durable request at the store.
use super::*;

impl Wss {
    pub(in crate::sync::notifications) async fn repair_worker(self, store: SharedStore) {
        let mut pending = false;
        loop {
            tokio::select! {
                _ = self.repair.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(2)), if pending => {}
            }
            pending = false;
            let route = self
                .channel
                .lock()
                .expect("peer watch lock poisoned")
                .clone();
            let Some(route) = route else { continue };
            // Healthy links need no periodic database access. A new incident
            // or negotiated connection wakes this worker, including after restart.
            if !local(store.clone(), |s| s.has_data_link_rollback())
                .await
                .unwrap_or(true)
            {
                continue;
            }
            pending = true;
            let Ok(Some((peer, wire))) = local(store.clone(), |s| s.next_repair_request()).await
            else {
                continue;
            };
            let (reply, result) = oneshot::channel();
            if route
                .channel
                .try_send(Request {
                    peer,
                    payload: wire.clone(),
                    reply,
                })
                .is_err()
            {
                continue;
            }
            if let Ok(Ok(response)) = tokio::time::timeout(REPLY_TIMEOUT, result).await {
                let _ = local(store.clone(), move |s| {
                    s.confirm_repair_request(&peer.to_string(), &wire, &response)
                })
                .await;
            }
        }
    }
}
