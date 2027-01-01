//! Every service data request is addressed to a route absent on legacy relays.
//! A direct operation has no inline relay boundary and needs its own online decision.
use super::*;
use reqwest::{Method, RequestBuilder};

pub(crate) const REVISION: &str = "x-gent-revision";
const PEERS: &str = "x-gent-peers";
pub(crate) const FEATURE: &str = "x-gent-suspension";

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) revision: u64,
    peers: BTreeSet<String>,
}

impl Scope {
    pub(crate) fn new(revision: u64, peers: BTreeSet<String>) -> Result<Self> {
        ensure!(
            revision <= gent_protocol::configuration_log::MAX_SEQUENCE
                && peers.len() <= 64
                && peers
                    .iter()
                    .all(|p| gent_protocol::configuration_log::valid_id(p)),
            "invalid transport participants"
        );
        Ok(Self { revision, peers })
    }

    pub(super) fn headers(&self, request: RequestBuilder) -> RequestBuilder {
        let request = request.header(REVISION, self.revision);
        if self.peers.is_empty() {
            request
        } else {
            request.header(
                PEERS,
                self.peers.iter().cloned().collect::<Vec<_>>().join(","),
            )
        }
    }
}

pub(super) fn request(
    client: &Client,
    origin: &Url,
    method: reqwest::Method,
    path: &str,
    scope: Option<&Scope>,
) -> Result<reqwest::RequestBuilder> {
    match scope {
        Some(scope) => Ok(scope.headers(client.request(
            method,
            origin.join(&format!("v3/{}", path.trim_start_matches('/')))?,
        ))),
        None => Ok(client.request(method, origin.join(path)?)),
    }
}

pub(super) async fn send(
    request: RequestBuilder,
    scope: Option<&Scope>,
) -> Result<reqwest::Response> {
    let response = network_error::send(request).await?;
    let status = response.status();
    // Existing item reads use 404/410 as a successful empty result. A missing
    // versioned route on an old relay cannot attest that the item is absent.
    if scope.is_some()
        && (status.is_success()
            || matches!(
                status,
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::GONE
            ))
    {
        ensure!(
            response.headers().get(FEATURE).is_some_and(|v| v == "1"),
            "service data admission requires a relay upgrade ({status})"
        );
    }
    Ok(response)
}

impl Relay {
    pub(crate) fn service(&self) -> bool {
        // open_at has already validated the credential format on disk.
        self.authorization
            .as_bytes()
            .starts_with(b"Bearer gent_t1.")
    }

    pub(super) async fn for_stream(&self, store: SharedStore, stream: Stream) -> Result<Self> {
        let scope = local(store, move |s| s.stream_scope(&stream)).await?;
        Ok(self.with_scope(scope))
    }

    pub(crate) fn with_scope(&self, scope: Scope) -> Self {
        let mut relay = self.clone();
        relay.scope = self.service().then_some(scope);
        relay
    }

    pub(crate) fn data_request(&self, method: Method, url: Url) -> Result<RequestBuilder> {
        ensure!(
            !self.service() || self.scope.is_some(),
            "missing service data admission scope"
        );
        request(
            &self.client,
            &self.origin,
            method,
            url.path(),
            self.scope.as_ref(),
        )
    }

    pub(crate) async fn send_data(&self, request: RequestBuilder) -> Result<reqwest::Response> {
        send(request, self.scope.as_ref()).await
    }

    pub(super) async fn admit(&self, scope: &Scope, configuration: &Notify) -> Result<()> {
        let path = if scope.peers.is_empty() {
            "v1/configuration/admission/self"
        } else {
            "v1/configuration/admission"
        };
        let request = self
            .client
            .get(self.origin.join(path)?)
            .header(header::CACHE_CONTROL, "no-store");
        let response = scope.headers(request).send().await?;
        // A reused peer connection may have no new handshake. A policy
        // refusal still prompts a signed read; it never admits the request.
        if matches!(
            response.status(),
            StatusCode::FORBIDDEN | StatusCode::CONFLICT
        ) {
            configuration.notify_one();
        }
        ensure!(
            response.status() != StatusCode::NOT_FOUND,
            "service data admission requires a relay upgrade ({})",
            response.status()
        );
        // Retain a typed status for established Shell sessions. Never infer
        // retryability from relay text or include the request URL.
        response
            .error_for_status_ref()
            .map_err(reqwest::Error::without_url)
            .with_context(|| {
                format!("service data admission unavailable ({})", response.status())
            })?;
        ensure!(
            response.status() == StatusCode::NO_CONTENT,
            "service data admission unavailable ({})",
            response.status()
        );
        ensure!(
            response.headers().get(FEATURE).is_some_and(|v| v == "1"),
            "service data admission requires a relay upgrade ({})",
            response.status()
        );
        Ok(())
    }
}

/// Admit local RPC payloads against the same service policy as transport. An
/// empty list includes the native caller; hosted identities must be supplied.
pub(crate) async fn local_data(store: SharedStore, participants: Vec<String>) -> Result<()> {
    let (relay, scope, health) = local(store, move |s| {
        Ok((
            s.transport_relay.clone(),
            s.local_data_scope(&participants)?,
            s.sync_health.clone(),
        ))
    })
    .await?;
    if let Some(relay) = relay.filter(Relay::service) {
        relay.admit(&scope, &health.configuration_contact).await?;
    }
    Ok(())
}

/// Called immediately before a bounded application send/accept, including on reused
/// QUIC connections. No successful verdict is saved in a connection or in the store.
pub(super) async fn direct(
    store: SharedStore,
    endpoint: iroh::EndpointId,
    mut participants: Vec<String>,
) -> Result<()> {
    let (relay, scope, health) = local(store, move |s| {
        participants.push(s.direct_binding(endpoint, false)?.0);
        let scope = s.transport_scope(&participants)?;
        Ok((s.transport_relay.clone(), scope, s.sync_health.clone()))
    })
    .await?;
    if let Some(relay) = relay.filter(Relay::service) {
        relay.admit(&scope, &health.configuration_contact).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::test_http::server_with_headers;
    use futures_util::FutureExt;
    use uuid::Uuid;

    #[tokio::test]
    async fn direct_admission_has_no_positive_cache_or_legacy_fallback() {
        let echo = "X-Gent-Suspension: 1\r\n";
        let (relay, requests) = server_with_headers(vec![
            (204, vec![], echo),
            (403, vec![], echo),
            (409, vec![], echo),
            (204, vec![], ""),
            (404, vec![], ""),
            (0, vec![], ""),
            (204, vec![], echo),
        ])
        .await;
        let peer = Uuid::new_v4().to_string();
        let helper = Uuid::new_v4().to_string();
        let peers = BTreeSet::from([peer, helper]);
        let scope = Scope::new(7, peers.clone()).unwrap();
        let configuration = Notify::new();
        relay.admit(&scope, &configuration).await.unwrap();
        assert!(configuration.notified().now_or_never().is_none());
        for expected_hint in [true, true, false, false, false] {
            assert!(relay.admit(&scope, &configuration).await.is_err());
            assert_eq!(
                configuration.notified().now_or_never().is_some(),
                expected_hint
            );
        }
        relay
            .admit(&Scope::new(9, peers.clone()).unwrap(), &configuration)
            .await
            .unwrap();
        let requests = requests.await.unwrap();
        assert_eq!(requests.len(), 7);
        let header = format!(
            "x-gent-peers: {}\r\n",
            peers.into_iter().collect::<Vec<_>>().join(",")
        );
        for (i, (line, body)) in requests.iter().enumerate() {
            assert!(line.starts_with("GET /v1/configuration/admission HTTP/1.1"));
            assert!(line.contains(&header));
            assert!(line.contains(if i == 6 {
                "x-gent-revision: 9\r\n"
            } else {
                "x-gent-revision: 7\r\n"
            }));
            assert!(body.is_empty());
        }
    }

    #[tokio::test]
    async fn native_only_admission_declares_revision_without_a_synthetic_peer() -> Result<()> {
        let (relay, requests) =
            server_with_headers(vec![(204, vec![], "X-Gent-Suspension: 1\r\n")]).await;
        relay
            .admit(&Scope::new(14, BTreeSet::new())?, &Notify::new())
            .await?;
        let received = requests.await?;
        assert!(
            received[0]
                .0
                .starts_with("GET /v1/configuration/admission/self ")
        );
        assert!(received[0].0.contains("x-gent-revision: 14\r\n"));
        assert!(!received[0].0.contains("x-gent-peers"));
        Ok(())
    }

    #[tokio::test]
    async fn standalone_ciphertext_client_sends_only_a_pre_policy_revision() -> Result<()> {
        let (authority, requests) = server_with_headers(vec![(409, vec![], "")]).await;
        let root = tempfile::tempdir()?;
        let home = root.path().join("node");
        let credential = format!("gent_t1.1.{}", "0".repeat(64));
        config::write_private(&home.join("relay.key"), credential.as_bytes())?;
        let relay = crate::file_transport::FileRelay::open(
            &config::RelayConfig {
                endpoint: authority.origin.to_string(),
                credential_file: "relay.key".into(),
            },
            &home,
        )?;
        let id = Uuid::new_v4().to_string();
        assert!(relay.status(&id).await.is_err());
        let calls = requests.await?;
        assert_eq!(calls.len(), 1);
        assert!(calls[0].0.starts_with(&format!("GET /v3/v1/objects/{id} ")));
        assert!(calls[0].0.contains("x-gent-revision: 0\r\n"));
        assert!(!calls[0].0.contains("x-gent-peers"));
        Ok(())
    }

    #[tokio::test]
    async fn objects_require_scope_and_use_only_the_enforcing_route() {
        let (mut relay, requests) = server_with_headers(vec![(403, vec![], "")]).await;
        relay.authorization = header::HeaderValue::from_static("Bearer gent_t1.synthetic");
        let id = Uuid::new_v4().to_string();
        let peer = Uuid::new_v4().to_string();
        let files = crate::file_transport::FileRelay::from_relay(relay);
        assert!(files.status(&id).await.is_err());
        let files = files.with_scope(Scope::new(5, BTreeSet::from([peer.clone()])).unwrap());
        assert!(files.status(&id).await.is_err());
        let received = requests.await.unwrap();
        assert_eq!(received.len(), 1);
        assert!(
            received[0]
                .0
                .starts_with(&format!("GET /v3/v1/objects/{id} "))
        );
        assert!(received[0].0.contains(&format!("x-gent-peers: {peer}\r\n")));
    }

    #[tokio::test]
    async fn missing_object_requires_authoritative_service_response() -> Result<()> {
        let (relay, requests) = super::test_http::service(vec![
            (404, vec![], ""),
            (404, vec![], "X-Gent-Suspension: 1\r\n"),
        ])
        .await;
        let files = crate::file_transport::FileRelay::from_relay(relay)
            .with_scope(Scope::new(5, BTreeSet::from([Uuid::new_v4().to_string()]))?);
        let object = Uuid::new_v4().to_string();
        let error = files.status(&object).await.unwrap_err();
        assert!(error.to_string().contains("relay upgrade"));
        assert!(files.status(&object).await?.is_none());
        assert_eq!(requests.await?.len(), 2);
        Ok(())
    }
}
