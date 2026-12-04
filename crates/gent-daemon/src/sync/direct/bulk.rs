//! Range pulls use a physically separate IP-only endpoint. The ordinary signed
//! endpoint may relay the locator exchange, but cannot negotiate the payload ALPN.
use super::*;
use iroh::endpoint::Builder;
use std::net::{IpAddr, SocketAddr};
use tokio::sync::{mpsc, watch};
mod pump;
mod wire;

pub(super) const LOCATOR: &[u8] = b"gent/file-range-address/1";
const PAYLOAD: &[u8] = b"gent/file-range/1";
pub(super) const IDLE: Duration = Duration::from_secs(45);
const CONNECT: Duration = Duration::from_secs(10);
const LINKS: usize = 12;
const WORKERS: usize = 2;

#[cfg(feature = "test-entitlements")]
pub(super) fn loopback_fixture() -> bool {
    std::env::var_os("GENT_TEST_LOOPBACK_QUIC").is_some_and(|v| v == "1")
}

#[derive(Clone)]
pub(super) struct Routes {
    endpoint: Endpoint,
    dial: mpsc::Sender<EndpointAddr>,
    links: watch::Receiver<BTreeMap<EndpointId, Connection>>,
}

pub(super) struct Transport {
    pub(super) routes: Routes,
    listener: JoinHandle<()>,
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

fn configure(builder: Builder) -> Result<Builder> {
    #[cfg(feature = "test-entitlements")]
    if loopback_fixture() {
        return Ok(builder.clear_ip_transports().bind_addr("127.0.0.1:0")?);
    }
    Ok(builder)
}

impl Transport {
    pub(super) async fn start(
        key: SecretKey,
        store: SharedStore,
        metrics: Arc<Metrics>,
    ) -> Result<Self> {
        let builder = Endpoint::builder(presets::Minimal)
            .hooks(super::contact::Contact::new(&store))
            .secret_key(key)
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .alpns(vec![PAYLOAD.to_vec()])
            .transport_config(
                QuicTransportConfig::builder()
                    .max_concurrent_bidi_streams((WORKERS as u32).into())
                    .max_concurrent_uni_streams(0u32.into())
                    .build(),
            );
        let endpoint = configure(builder)?.bind().await?;
        let (dial, dials) = mpsc::channel(LINKS);
        let (peers, links) = watch::channel(BTreeMap::new());
        let listener = tokio::spawn(listen(endpoint.clone(), store, metrics, dials, peers));
        Ok(Self {
            routes: Routes {
                endpoint,
                dial,
                links,
            },
            listener,
        })
    }
}

async fn listen(
    endpoint: Endpoint,
    store: SharedStore,
    metrics: Arc<Metrics>,
    mut dials: mpsc::Receiver<EndpointAddr>,
    peers: watch::Sender<BTreeMap<EndpointId, Connection>>,
) {
    let mut tasks = JoinSet::new();
    let serving = Arc::new(Semaphore::new(WORKERS));
    loop {
        let connect = tokio::select! {
            Some(_) = tasks.join_next(), if !tasks.is_empty() => { continue; }
            pending = endpoint.accept() => {
                let Some(pending) = pending else { break };
                if tasks.len() >= LINKS { pending.refuse(); continue; }
                futures_util::future::Either::Left(async move { Ok::<_,anyhow::Error>(pending.await?) })
            }
            addr = dials.recv() => {
                let Some(addr) = addr else { break };
                if tasks.len() >= LINKS || peers.borrow().get(&addr.id).is_some_and(|c| c.close_reason().is_none()) { continue; }
                let endpoint = endpoint.clone();
                futures_util::future::Either::Right(async move { Ok(endpoint.connect(addr, PAYLOAD).await?) })
            }
        };
        let peers = peers.clone();
        let store = store.clone();
        let metrics = metrics.clone();
        let serving = serving.clone();
        tasks.spawn(async move {
            let conn = tokio::time::timeout(CONNECT, connect).await??;
            let id = conn.remote_id();
            let peer = binding(store.clone(), id).await?;
            ensure!(conn.alpn() == PAYLOAD, "unexpected file protocol");
            peers.send_modify(|links| {
                links.retain(|_, c| c.close_reason().is_none());
                links.insert(id, conn.clone());
            });
            let service = wire::serve(&conn, store, peer, &metrics, &serving);
            tokio::pin!(service);
            let result = tokio::select! {
                result = &mut service => result,
                () = idle(&conn, IDLE) => {
                    conn.close(0u32.into(), b"file session idle");
                    // An in-flight blocking read still owns its reader permit.
                    service.await
                }
            };
            conn.close(0u32.into(), b"file session ended");
            peers.send_modify(|links| links.retain(|_, c| c.close_reason().is_none()));
            result
        });
    }
}

// Iroh keepalives must not retain a payload slot indefinitely. Include STREAM
// frames in both directions: either peer can be the QUIC initiator or the reader.
async fn idle(conn: &Connection, interval: Duration) {
    let frames = || {
        let stats = conn.stats();
        (stats.frame_tx.stream, stats.frame_rx.stream)
    };
    let mut previous = frames();
    loop {
        tokio::time::sleep(interval).await;
        let current = frames();
        if current == previous {
            return;
        }
        previous = current;
    }
}

async fn binding(store: SharedStore, endpoint: EndpointId) -> Result<String> {
    local(store, move |s| {
        ensure!(s.direct_settings()?.udp, "direct UDP disabled");
        Ok(s.direct_binding(endpoint, false)?.0)
    })
    .await
}

fn loopback_control(conn: &Connection) -> bool {
    conn.paths().iter().any(|p| {
        p.is_selected() && matches!(p.remote_addr(), TransportAddr::Ip(a) if a.ip().is_loopback())
    })
}

fn ip_candidate(addr: &SocketAddr, loopback: bool) -> bool {
    let ip = addr.ip();
    addr.port() != 0
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && (loopback || !ip.is_loopback())
        && match ip {
            IpAddr::V4(v4) => !v4.is_broadcast() && !v4.is_link_local(),
            IpAddr::V6(v6) => !v6.is_unicast_link_local(),
        }
}

fn candidates(endpoint: &Endpoint, loopback: bool) -> Result<Vec<u8>> {
    let addrs: Vec<_> = endpoint
        .addr()
        .ip_addrs()
        .copied()
        .filter(|a| ip_candidate(a, loopback))
        .take(16)
        .collect();
    Ok(serde_json::to_vec(&addrs)?)
}

impl Routes {
    fn schedule(&self, id: EndpointId, bytes: &[u8], loopback: bool) -> Result<()> {
        let ips: Vec<SocketAddr> = serde_json::from_slice(bytes)?;
        ensure!(ips.len() <= 16, "too many direct file addresses");
        let addr = EndpointAddr::from_parts(
            id,
            ips.into_iter()
                .filter(|a| ip_candidate(a, loopback))
                .map(TransportAddr::Ip),
        );
        if !addr.is_empty() {
            let _ = self.dial.try_send(addr);
        }
        Ok(())
    }
}

// Only locator bytes travel on the shared endpoint. Both parties dial so a
// route reachable in just one direction can carry requests in either direction.
pub(super) async fn locate(conn: &Connection, routes: &Routes, store: SharedStore) -> Result<()> {
    let id = conn.remote_id();
    binding(store.clone(), id).await?;
    admission::direct(store, id, vec![]).await?;
    let (mut send, mut recv) = conn.accept_bi().await?;
    let addresses = recv.read_to_end(2048).await?;
    let loopback = loopback_control(conn);
    routes.schedule(id, &addresses, loopback)?;
    send.write_all(&candidates(&routes.endpoint, loopback)?)
        .await?;
    send.finish()?;
    send.stopped().await?;
    Ok(())
}

impl Direct {
    async fn range_connection(&self, store: SharedStore, peer: String) -> Result<Connection> {
        let bulk = self.bulk.as_ref().context("direct UDP unavailable")?;
        let routes = &bulk.routes;
        let target = local(store.clone(), move |s| s.peer_file_source(&peer))
            .await?
            .context("no peer route")?;
        let id = target.id();
        let mut links = routes.links.clone();
        if let Some(conn) = links
            .borrow()
            .get(&id)
            .filter(|c| c.close_reason().is_none())
        {
            return Ok(conn.clone());
        }
        let NativeTarget::Advertised(addr) = target else {
            anyhow::bail!("awaiting a current peer address")
        };
        binding(store.clone(), id).await?;
        admission::direct(store, id, vec![]).await?;
        let conn = self
            .endpoint
            .connect(self.primary_address(addr), LOCATOR)
            .await?;
        let loopback = loopback_control(&conn);
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(&candidates(&routes.endpoint, loopback)?)
            .await?;
        send.finish()?;
        routes.schedule(id, &recv.read_to_end(2048).await?, loopback)?;
        let available = links
            .wait_for(|map| map.get(&id).is_some_and(|c| c.close_reason().is_none()))
            .await?;
        Ok(available[&id].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn idle_payload_connections_expire_after_activity_in_either_direction() -> Result<()> {
        async fn endpoint() -> Result<Endpoint> {
            Ok(Endpoint::builder(presets::Minimal)
                .clear_address_lookup()
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")?
                .relay_mode(RelayMode::Disabled)
                .alpns(vec![PAYLOAD.to_vec()])
                .bind()
                .await?)
        }
        let (listener, client) = tokio::try_join!(endpoint(), endpoint())?;
        let addr = EndpointAddr::new(listener.id()).with_ip_addr(listener.bound_sockets()[0]);
        let (outbound, inbound) = tokio::try_join!(
            async { Ok::<_, anyhow::Error>(client.connect(addr, PAYLOAD).await?) },
            async {
                Ok(listener
                    .accept()
                    .await
                    .context("missing connection")?
                    .await?)
            }
        )?;
        let cycle = Duration::from_millis(300);
        let observer = idle(&outbound, cycle);
        tokio::pin!(observer);
        let traffic = async {
            let (mut outgoing, mut response) = outbound.open_bi().await?;
            outgoing.write_all(b"a").await?;
            let (mut incoming, mut request) = inbound.accept_bi().await?;
            request.read_exact(&mut [0]).await?;
            // The observed connection sends once, then only receives.
            for _ in 0..8 {
                incoming.write_all(b"r").await?;
                response.read_exact(&mut [0]).await?;
                tokio::time::sleep(cycle / 4).await;
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::select! {
            () = &mut observer => anyhow::bail!("active direct stream expired"),
            result = traffic => result?,
        }
        tokio::time::timeout(cycle * 3, observer).await?;
        Ok(())
    }
}
