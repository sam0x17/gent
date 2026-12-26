//! Race transports without sending an application operation on any candidate.
//! Keep the selected QUIC connection for the entire PTY lifetime.
use super::*;

pub(super) struct Route {
    pub(super) conn: Connection,
    pub(super) helper: Option<HelperPeer>,
}

impl Route {
    fn rank(&self) -> (bool, Duration) {
        let paths = self.conn.paths();
        let Some(path) = paths.iter().find(|p| p.is_selected()) else {
            return (true, Duration::MAX);
        };
        (
            !matches!(path.remote_addr(), TransportAddr::Ip(_)),
            self.conn.rtt(path.id()).unwrap_or(Duration::MAX),
        )
    }

    pub(super) fn description(&self) -> Value {
        let (relayed, rtt) = self.rank();
        json!({"path":if !relayed {"direct"} else if self.helper.is_some() {"helper"} else {"configured_relay"},
            "helper":self.helper.as_ref().filter(|_|relayed).map(HelperPeer::helper_node),
            "rtt_ms":(rtt!=Duration::MAX).then_some(rtt.as_secs_f64()*1000.0)})
    }

    pub(super) async fn dial(
        direct: &Direct,
        store: SharedStore,
        target: NativeTarget,
    ) -> Result<Self> {
        let peer = target.id();
        let primary = async {
            let NativeTarget::Advertised(address) = target else {
                return None;
            };
            let address = direct.primary_address(address);
            if address.addrs.is_empty() {
                return None;
            }
            let conn = direct.endpoint.connect(address, ALPN).await.ok()?;
            (conn.remote_id() == peer && conn.alpn() == ALPN).then_some(Self { conn, helper: None })
        };
        let helper = async {
            let hints = local(store, move |s| s.helper_hints(peer)).await.ok()?;
            let (conn, pin) = direct.routes.tunnel(peer, &hints).await?;
            Some(Self {
                conn,
                helper: Some(pin),
            })
        };
        use futures_util::FutureExt;
        let candidates = futures_util::stream::FuturesUnordered::new();
        candidates.push(primary.boxed());
        candidates.push(helper.boxed());
        let mut valid = candidates.filter_map(std::future::ready);
        let first = valid
            .next()
            .await
            .context("no live Gent tunnel route to this destination")?;
        if !first.rank().0 {
            return Ok(first);
        }
        // Give a direct path time to displace a relay, without waiting for
        // the full connection deadline on networks that block UDP.
        let second = tokio::time::timeout(Duration::from_millis(350), valid.next())
            .await
            .ok()
            .flatten();
        Ok(second.filter(|s| s.rank() < first.rank()).unwrap_or(first))
    }
}
