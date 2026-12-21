//! Repair negotiation runs independently of the fenced application streams.
//! Each response is verified against the exact durable request at the store.
use super::*;

impl Wss {
    pub(in crate::sync::notifications) async fn repair_worker(
        self,
        store: SharedStore,
        health: Arc<Health>,
    ) {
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
            let (peer, wire) = match local(store.clone(), |s| s.next_repair_request()).await {
                Ok(Some(request)) => request,
                Ok(None) => continue,
                Err(_) => {
                    self.metrics.repair_errors.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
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
            self.metrics.repair_requests.fetch_add(1, Ordering::Relaxed);
            match tokio::time::timeout(REPLY_TIMEOUT, result).await {
                Ok(Ok(response)) => {
                    let verified = local(store.clone(), move |s| {
                        s.confirm_repair_request(&peer.to_string(), &wire, &response)
                    })
                    .await
                    .is_ok();
                    let counter = if verified {
                        &self.metrics.repair_verified
                    } else {
                        &self.metrics.repair_errors
                    };
                    counter.fetch_add(1, Ordering::Relaxed);
                }
                Ok(Err(_)) => {} // Peer unavailable or connection replaced.
                Err(_) => {
                    // With all ordinary streams fenced there may be no other
                    // traffic to discover a half-open watch.
                    self.metrics.repair_timeouts.fetch_add(1, Ordering::Relaxed);
                    health.verify_watch.notify_one();
                }
            }
        }
    }
}
