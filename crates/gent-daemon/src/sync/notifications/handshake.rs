//! Negotiate peer delivery on the node's watch. Older relays can reject a
//! duplicate peer offer with 409 while still admitting a V2 hint subscription.
use super::Relay;
use anyhow::{Context, Result};
use gent_protocol::{transport_watch, transport_wss as wire};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Error, client::IntoClientRequest, protocol::WebSocketConfig},
};

#[derive(Debug)]
pub(super) struct UpgradeRequired;

impl std::fmt::Display for UpgradeRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("service watch requires a relay upgrade")
    }
}

#[derive(Debug)]
pub(super) struct Conflict {
    pub other: uuid::Uuid,
    pub selected_elsewhere: bool,
}

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another machine is active for this node")
    }
}

const MACHINE: &str = "x-gent-machine";

pub(super) async fn connect(
    relay: &Relay,
    url: &str,
    mut offer: bool,
    take_over: bool,
    revision: Option<u64>,
    selected: Option<uuid::Uuid>,
) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, bool, bool)> {
    loop {
        // Each attempt generates a fresh upgrade key and uses the same trusted
        // origin, TLS settings and bearer. The connector never follows redirects.
        let mut request = url.into_client_request()?;
        let headers = request.headers_mut();
        if let Some(revision) = revision {
            headers.insert(
                crate::sync::admission::REVISION,
                revision.to_string().parse()?,
            );
        }
        if let Some(cluster) = &relay.cluster {
            headers.insert("X-Gent-Cluster", cluster.parse()?);
        }
        headers.insert(
            transport_watch::PASSIVE_HEADER,
            transport_watch::PASSIVE_VERSION.parse()?,
        );
        headers.insert("X-Gent-Watch", "2".parse()?);
        headers.insert("X-Gent-Authority", "3".parse()?);
        headers.insert("Authorization", relay.authorization.clone());
        if offer {
            headers.insert(wire::HEADER, wire::OFFER.parse()?);
            if take_over {
                headers.insert(wire::HANDOFF, "1".parse()?);
                if revision.is_some() {
                    // The id is unique to this handshake, including on a cloned disk.
                    headers.insert(MACHINE, uuid::Uuid::new_v4().to_string().parse()?);
                    if let Some(id) = selected {
                        headers.insert("x-gent-replace", id.to_string().parse()?);
                    }
                }
            }
        }
        let limit = if offer {
            wire::MAX_FRAME
        } else {
            transport_watch::MAX_BYTES
        };
        let config = WebSocketConfig::default()
            .read_buffer_size(4096)
            .write_buffer_size(0)
            .max_write_buffer_size(limit * 2)
            .max_message_size(Some(limit))
            .max_frame_size(Some(limit));
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            connect_async_with_config(request, Some(config), true),
        )
        .await
        .context("push connection timed out")?;
        match result {
            Err(Error::Http(response))
                if revision.is_some() && matches!(response.status().as_u16(), 404 | 405) =>
            {
                return Err(anyhow::Error::msg(UpgradeRequired));
            }
            Err(Error::Http(response))
                if offer
                    && take_over
                    && revision.is_some()
                    && response.status().as_u16() == 423 =>
            {
                let other = response
                    .headers()
                    .get(MACHINE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<uuid::Uuid>().ok())
                    .filter(|v| !v.is_nil())
                    .context("invalid machine conflict")?;
                return Err(anyhow::Error::msg(Conflict {
                    other,
                    selected_elsewhere: false,
                }));
            }
            Err(Error::Http(response)) if offer && response.status().as_u16() == 409 => {
                offer = false
            }
            result => {
                let (socket, response) = result?;
                anyhow::ensure!(
                    revision.is_none()
                        || response
                            .headers()
                            .get(crate::sync::admission::FEATURE)
                            .is_some_and(|v| v == "1"),
                    UpgradeRequired
                );
                let negotiated = offer
                    && response
                        .headers()
                        .get(wire::HEADER)
                        .is_some_and(|value| value == wire::OFFER);
                let passive = response
                    .headers()
                    .get(transport_watch::PASSIVE_HEADER)
                    .is_some_and(|v| v == transport_watch::PASSIVE_VERSION);
                return Ok((socket, negotiated, passive));
            }
        }
    }
}

#[cfg(test)]
mod tests;
