//! An established stream still requires fresh authorization on both ends.
//! A retry repeats only the read-only admission check, never terminal traffic.
use super::*;
use tokio::time::{sleep, sleep_until, timeout, timeout_at};

fn transient(error: &anyhow::Error) -> bool {
    let Some(error) = error.downcast_ref::<reqwest::Error>() else {
        return false;
    };
    match error.status() {
        Some(status) => matches!(status.as_u16(), 500 | 502 | 503 | 504),
        None => error.is_timeout() || error.is_connect() || error.is_request(),
    }
}

async fn renew<F: Future<Output = Result<()>>>(check: impl Fn() -> F) -> Result<()> {
    // Start early. All attempts together must fit within the old 30 second
    // cadence plus one operation timeout, even if the first request hangs.
    let start = Instant::now();
    let deadline = start + Duration::from_secs(30) + OPERATION;
    sleep_until(start + Duration::from_secs(25)).await;
    timeout_at(deadline, retry(check)).await?
}

async fn retry<F: Future<Output = Result<()>>>(check: impl Fn() -> F) -> Result<()> {
    for delay in [250, 750] {
        match timeout(OPERATION, check()).await {
            Ok(Err(error)) if transient(&error) => (),
            Ok(result) => return result,
            Err(_) => (),
        }
        sleep(Duration::from_millis(delay)).await;
    }
    timeout(OPERATION, check()).await?
}

impl Peer {
    pub(super) async fn monitor(
        &self,
        store: SharedStore,
        conn: &Connection,
        req: Option<&Request>,
        permit: OwnedSemaphorePermit,
    ) -> Result<()> {
        // Local grant, membership and endpoint checks continue even while the
        // service request is stalled. Neither check depends on PTY activity.
        let online = async {
            loop {
                if let Err(error) = renew(|| self.admit(store.clone())).await {
                    eprintln!("Gent Shell closed because online access could not be verified");
                    return Err(error);
                }
            }
        };
        let local = async {
            loop {
                sleep(Duration::from_secs(1)).await;
                ensure!(!permit.semaphore().is_closed(), "daemon stopping");
                self.verify(store.clone(), conn, Check::Established(req.cloned()))
                    .await?;
            }
        };
        tokio::select! {
            result = online => result,
            result = local => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_http::service;
    use std::cell::Cell;

    #[tokio::test]
    async fn rechecks_after_service_failure_or_lost_response_but_needs_positive_admission() {
        let echo = "X-Gent-Suspension: 1\r\n";
        let (relay, requests) = service(vec![
            (503, vec![], ""),
            (0, vec![], ""),
            (204, vec![], echo),
            (403, vec![], echo),
            (409, vec![], echo),
            (204, vec![], ""),
            (404, vec![], ""),
            (204, vec![], echo),
        ])
        .await;
        let scope = admission::Scope::new(8, BTreeSet::from([Uuid::new_v4().to_string()])).unwrap();
        let configuration = Notify::new();
        let check = || relay.admit(&scope, &configuration);
        retry(check).await.unwrap();
        // Each denial, changed configuration or incompatible relay must stop
        // immediately, without consuming the next response.
        for _ in 0..4 {
            assert!(retry(check).await.is_err());
        }
        retry(check).await.unwrap();
        let calls = requests.await.unwrap();
        assert_eq!(calls.len(), 8);
        assert!(calls.iter().all(|c| c == &calls[0]));
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_retries_stay_inside_the_original_authorization_deadline() {
        let start = Instant::now();
        let calls = Cell::new(0);
        assert!(
            renew(|| {
                calls.set(calls.get() + 1);
                std::future::pending()
            })
            .await
            .is_err()
        );
        assert_eq!(calls.get(), 3);
        assert_eq!(start.elapsed(), Duration::from_secs(30) + OPERATION);
    }

    #[tokio::test(start_paused = true)]
    async fn slow_first_check_recovers_but_local_failure_is_final() {
        let calls = Cell::new(0);
        renew(|| async {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                std::future::pending::<()>().await;
            }
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(calls.get(), 2);
        assert!(
            renew(|| async {
                calls.set(calls.get() + 1);
                anyhow::bail!("unrecognized direct endpoint")
            })
            .await
            .is_err()
        );
        assert_eq!(calls.get(), 3);
    }
}
