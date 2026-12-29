//! The outbound watch carries mailbox hints and, after negotiation, peer
//! sessions. Only verified endpoint receipts advance confirmed history.
mod handshake;
pub(super) mod wss;
use super::{Relay, SharedStore, health::Health, schedule::Hints};
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use gent_protocol::transport_watch::{MAX_BYTES, Notice, WatchAck};
use gent_protocol::transport_wss as wire;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::{sync::Notify, task::JoinHandle, time::Instant};
use tokio_tungstenite::tungstenite::Message;

// A healthy notification subscription can outlive a failed peer upgrade or
// an unavailable entitlement at startup. Recheck only on secure hint-only watches.
const REOFFER_AFTER: Duration = Duration::from_secs(30);
const FULL_SCAN_INTERVAL: Duration = Duration::from_millis(50);

pub(super) struct Listener {
    pub(super) wss: wss::Wss,
    pub(super) initial: Arc<Notify>,
    connected: Arc<AtomicBool>,
    task: JoinHandle<()>,
    stats_task: JoinHandle<()>,
    repair_task: JoinHandle<()>,
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.connected.store(false, Ordering::SeqCst);
        self.task.abort();
        self.stats_task.abort();
        self.repair_task.abort();
    }
}
impl Listener {
    pub(super) fn start(
        relay: Relay,
        store: SharedStore,
        wakeup: Arc<Notify>,
        connected: Arc<AtomicBool>,
        hints: Arc<Hints>,
        health: Arc<Health>,
    ) -> Self {
        let wss = wss::Wss::new(&health);
        health.set_wss(wss.metrics.clone());
        let route = wss.clone();
        let stats_task = tokio::spawn(wss.clone().stats_worker(store.clone()));
        let repair_task = tokio::spawn(wss.clone().repair_worker(store.clone(), health.clone()));
        let flag = connected.clone();
        let initial = route.initial.clone();
        let task = tokio::spawn(async move {
            let mut delay = Duration::from_secs(1);
            let mut take_over = true;
            loop {
                let started = Instant::now();
                // Errors contain no application state and are not logged with
                // request headers, which carry the transport credential.
                let result =
                    listen(&relay, &wakeup, &health, &hints, &route, &store, take_over).await;
                if let Some(conflict) = result
                    .as_ref()
                    .err()
                    .and_then(|e| e.downcast_ref::<handshake::Conflict>())
                {
                    let other = conflict.other;
                    let selected_elsewhere = conflict.selected_elsewhere;
                    let saved = super::local(store.clone(), move |s| {
                        let (_, home) = s.relay_settings().context("no local relay")?;
                        crate::machine::pause(&home, other, selected_elsewhere)
                    })
                    .await;
                    if saved.is_err() {
                        eprintln!("Gent could not save the machine choice. Stopping networking.");
                    }
                    flag.store(false, Ordering::SeqCst);
                    health.machine_conflict.notify_one();
                    return;
                }
                route.initial.notify_one();
                // A returning service client may be denied the data watch
                // before it can receive "ready". Its ordered reads still work.
                if relay.service()
                    && result.as_ref().is_err_and(|error| {
                        matches!(
                            error.downcast_ref::<tokio_tungstenite::tungstenite::Error>(),
                            Some(tokio_tungstenite::tungstenite::Error::Http(response))
                                if matches!(response.status().as_u16(), 403 | 409)
                        )
                    })
                {
                    health.configuration_contact.notify_one();
                }
                health.watch_ended(
                    result.as_ref().err().map(|e| safe_reason(e)),
                    started.elapsed(),
                );
                hints.set_passive(false);
                if flag.swap(false, Ordering::SeqCst) {
                    hints.all();
                }
                wakeup.notify_one();
                // A replacement owns the route now. Rejoin immediately for
                // hints and only claim a vacant route on future reconnects.
                if result.is_ok() {
                    take_over = false;
                    delay = Duration::from_secs(1);
                    continue;
                }
                if started.elapsed() >= Duration::from_secs(30) {
                    delay = Duration::from_secs(1);
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(30));
            }
        });
        Self {
            initial,
            connected,
            task,
            stats_task,
            repair_task,
            wss,
        }
    }
    pub(super) fn reconcile_after(&self) -> Duration {
        Duration::from_secs(5)
    }
}

#[derive(Debug)]
struct Reoffer;

impl std::fmt::Display for Reoffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("retry peer watch negotiation")
    }
}

fn safe_reason(error: &anyhow::Error) -> &'static str {
    if error.is::<Reoffer>() {
        return "retry_peer_watch";
    }
    if error.is::<handshake::UpgradeRequired>() {
        return "relay_upgrade_required";
    }
    if error
        .downcast_ref::<tokio::time::error::Elapsed>()
        .is_some()
    {
        "timeout"
    } else if let Some(error) = error.downcast_ref::<tokio_tungstenite::tungstenite::Error>() {
        match error {
            tokio_tungstenite::tungstenite::Error::Http(response)
                if response.status().as_u16() == 401 || response.status().as_u16() == 403 =>
            {
                "authorization"
            }
            tokio_tungstenite::tungstenite::Error::Http(_) => "http_handshake",
            tokio_tungstenite::tungstenite::Error::Io(_) => "connection",
            _ => "websocket_protocol",
        }
    } else {
        "closed_or_invalid_notice"
    }
}

// Established sockets can span a local config change. Bind each data frame
// (including statistics) to the current signed membership at dispatch/accept.
async fn admitted_frame(store: &SharedStore, bytes: &[u8]) -> Result<bool> {
    let peer = wire::Frame::decode(bytes)?.peer.to_string();
    Ok(
        super::local(store.clone(), move |s| s.transport_scope(&[peer]))
            .await
            .is_ok(),
    )
}

// Some(false) permits repair, but keeps ordinary traffic on mailboxes.
async fn peer_settings(store: &SharedStore, service: bool) -> Option<bool> {
    super::local(store.clone(), move |s| {
        s.require_node_delivery()?;
        let direct = matches!(
            s.configured_transport()?.direct,
            crate::config::Direct::Auto
        );
        Ok((service || direct).then_some(direct))
    })
    .await
    .ok()
    .flatten()
}

async fn listen(
    relay: &Relay,
    wakeup: &Notify,
    health: &Health,
    hints: &Hints,
    route: &wss::Wss,
    store: &SharedStore,
    take_over: bool,
) -> Result<()> {
    let revision = super::local(store.clone(), |s| s.watch_revision()).await?;
    let revision = relay.service().then_some(revision);
    let mut url = relay.origin.join(if revision.is_some() {
        "v3/v1/watch"
    } else {
        "v1/watch"
    })?;
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|_| anyhow::anyhow!("invalid push origin"))?;
    let eligible = peer_settings(store, relay.service()).await;
    let peer_data = eligible == Some(true);
    // Mailbox-only peers can repair a rolled-back pair over the cloud watch.
    // Their application traffic continues through the ordered mailboxes.
    let secure = scheme == "wss"
        || (crate::entitlements::FIXTURE_AUTHORITY && url.host_str() == Some("127.0.0.1"));
    let offered = secure && eligible.is_some();
    let selection = if offered && take_over && relay.service() {
        super::local(store.clone(), |s| match s.relay_settings() {
            Some((_, home)) => crate::machine::take_selection(&home),
            None => Ok(None),
        })
        .await?
    } else {
        None
    };
    let (mut socket, negotiated, passive) =
        handshake::connect(relay, url.as_str(), offered, take_over, revision, selection).await?;
    let mut peer: Option<wss::Connection> = None;
    let mut ready = false;
    let mut verifying = false;
    let mut deadline = Instant::now() + Duration::from_secs(5);
    let mut recheck = Instant::now() + REOFFER_AFTER;
    let mut dirty = false;
    let mut next_signal = Instant::now();
    let mut version = 1;
    let mut subscription = None;
    let mut seen = None;
    loop {
        tokio::select! {
            frame = async { peer.as_mut().expect("peer watch ready").next_send().await }, if peer.is_some() => {
                let frame = frame?;
                if !admitted_frame(store, &frame).await? { continue }
                let bytes = frame.len();
                tokio::time::timeout(Duration::from_secs(3), socket.send(Message::Binary(frame.into()))).await??;
                peer.as_ref().expect("peer watch ready").sent(bytes);
            }
            _ = hints.subscription_changed.notified(), if ready && version == 2 => {
                let value = hints.subscription(passive);
                if subscription.as_ref() != Some(&value) {
                    let text = serde_json::to_string(&value)?;
                    tokio::time::timeout(Duration::from_secs(5), socket.send(Message::Text(text.into()))).await??;
                    subscription = Some(value);
                }
            }
            _ = tokio::time::sleep_until(recheck), if ready && secure && peer.is_none() => {
                recheck = Instant::now() + REOFFER_AFTER;
                // Retry a declined offer only for actual repair work. If delivery
                // became available since startup, we must also be able to answer
                // a restored peer. Never take a route back after displacement.
                if (!offered || super::local(store.clone(), |s| s.has_data_link_rollback()).await?)
                    && peer_settings(store, relay.service()).await.is_some()
                {
                    return Err(anyhow::Error::msg(Reoffer));
                }
            }
            _ = health.verify_watch.notified(), if ready && !verifying => {
                // Only outstanding work or an explicit freshness request can
                // probe an apparently open route. Quiet sockets have no timer.
                tokio::time::timeout(Duration::from_secs(5), socket.send(Message::text("gent-ping-v1"))).await??;
                verifying = true;
                deadline = Instant::now() + Duration::from_secs(10);
            }
            _ = tokio::time::sleep_until(deadline), if !ready || verifying => anyhow::bail!("watch verification timed out"),
            _ = tokio::time::sleep_until(next_signal), if dirty => {
                wakeup.notify_one();
                dirty = false;
                next_signal = Instant::now() + FULL_SCAN_INTERVAL;
            }
            frame = socket.next() => {
                match frame.context("push channel closed")?? {
                    Message::Text(text) if peer.is_some() && relay.service() && text == "gent-check-machine-v1" => {
                        tokio::time::timeout(Duration::from_secs(3), socket.send(Message::text("gent-machine-present-v1"))).await??;
                    }
                    Message::Text(text) if ready && text == "gent-pong-v1" => verifying = false,
                    Message::Binary(bytes) => {
                        let peer = peer.as_mut().context("unnegotiated peer frame")?;
                        if admitted_frame(store, &bytes).await? { peer.received(&bytes, store)?; }
                    }
                    Message::Text(text) => {
                        ensure!(text.len() <= MAX_BYTES, "oversized notification");
                        let notice: Notice = serde_json::from_str(&text)?;
                        ensure!((1..=2).contains(&notice.version) && notice.streams.len() <= gent_protocol::transport_watch::MAX_INTERESTS && notice.streams.iter().all(|s|s.valid()), "unsupported push version or bounds");
                        match notice.event.as_str() {
                            "ready" if !ready => {
                                ready = true;
                                version = notice.version;
                                if version == 2 && negotiated {
                                    peer = Some(wss::Connection::open(route, peer_data));
                                }
                                hints.set_passive(passive && version == 2);
                                hints.subscription_changed.notify_one();
                                hints.reconnected();
                                health.connected.store(true, Ordering::SeqCst);
                                route.initial.notify_one();
                                // Reconcile after subscription to close the race
                                // with packets stored during the handshake.
                                wakeup.notify_one();
                            }
                            "changed" if ready => {
                                ensure!(notice.serial.is_some() == (passive && version == 2) && notice.version == version, "invalid watch serial or version");
                                if seen.is_none() || notice.serial > seen {
                                    if notice.version == 1 || notice.all {
                                        hints.all();
                                        dirty = true;
                                    } else if hints.changed(&notice.streams) {
                                        // The dirty set and Notify already merge repeated
                                        // changes. Only full scans need a timer.
                                        wakeup.notify_one();
                                    }
                                    seen = notice.serial;
                                }
                                if let Some(serial) = notice.serial {
                                    let text = serde_json::to_string(&WatchAck { seen: serial })?;
                                    tokio::time::timeout(Duration::from_secs(5), socket.send(Message::Text(text.into()))).await??;
                                }
                            },
                            _ => anyhow::bail!("invalid push event"),
                        }
                    }
                    Message::Close(Some(reason)) if peer.is_some() && relay.service() && u16::from(reason.code) == 4002 => {
                        let other = uuid::Uuid::parse_str(&reason.reason)?;
                        ensure!(!other.is_nil(), "invalid active machine");
                        return Err(anyhow::Error::msg(handshake::Conflict { other, selected_elsewhere: true }));
                    }
                    Message::Close(Some(reason)) if peer.is_some() && u16::from(reason.code) == wire::REPLACED => return Ok(()),
                    Message::Ping(_) => { tokio::time::timeout(Duration::from_secs(5), socket.flush()).await??; }
                    Message::Pong(_) => {}
                    _ => anyhow::bail!("invalid push frame"),
                }
            }
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn refused_service_watch_wakes_signed_sync_before_data_ready() -> Result<()> {
    use crate::{config, store::Store, sync::test_http};
    use std::sync::Mutex;

    let root = tempfile::tempdir()?;
    let home = root.path().join("node");
    config::initialize(&home, "watch-contact")?;
    for status in [403, 409] {
        let (relay, requests) = test_http::service(vec![(status, vec![], "")]).await;
        let mut store = Store::open(&home)?;
        store.transport_relay = Some(relay.clone());
        let health = store.sync_health.clone();
        let wakeup = store.sync_wakeup.clone();
        let listener = Listener::start(
            relay,
            Arc::new(Mutex::new(store)),
            wakeup,
            health.connected.clone(),
            Arc::default(),
            health.clone(),
        );
        tokio::time::timeout(
            Duration::from_secs(3),
            health.configuration_contact.notified(),
        )
        .await?;
        assert!(!health.connected.load(Ordering::SeqCst));
        drop(listener);
        let received = requests.await?;
        assert_eq!(received.len(), 1);
        assert!(received[0].0.starts_with("GET /v3/v1/watch "));
    }
    Ok(())
}
