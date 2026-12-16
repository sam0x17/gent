use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use gent_protocol::hosted_mcp::PASSIVE_HEADER;
use gent_protocol::web_failover::{Admission, Control, MAX_CONTROL_BYTES};
use sha2::{Digest, Sha256};

pub(super) const AVAILABILITY_HEADER: &str = "x-gent-web-availability";

pub(super) fn availability(parent: &Path) -> Result<&'static str> {
    Ok(
        match node_home::inspect(parent)?.availability()?.effective() {
            config::Availability::Always => "always",
            config::Availability::Occasional => "occasional",
            config::Availability::Auto => "auto",
        },
    )
}

#[derive(Debug)]
pub(in crate::web) enum TransportUnavailable {
    Send,
    Read,
}

impl std::fmt::Display for TransportUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Send => "web checkpoint service unavailable",
            Self::Read => "web checkpoint response unavailable",
        })
    }
}

impl std::error::Error for TransportUnavailable {}

pub(in crate::web) struct Client {
    pub parent: PathBuf,
    pub node: String,
    pub(super) route: gent_daemon::backend::TransportRoute,
    pub(super) prefix: String,
    http: reqwest::Client,
}

impl Client {
    pub fn new(parent: &Path, node: &str) -> Result<Self> {
        let origin = crate::web::origin(parent)?;
        let cfg = node_home::inspect(parent)?;
        let base = gent_protocol::hosted_mcp::node_base(&cfg.cluster.id, node)
            .context("invalid web identity")?;
        Ok(Self {
            parent: parent.into(),
            node: node.into(),
            route: crate::web::bridge_route(parent, &cfg, crate::auth::origin(&origin)?)?,
            prefix: base,
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(12))
                .build()?,
        })
    }

    pub fn credential(&self) -> Result<String> {
        let cfg = node_home::inspect(&self.parent)?;
        let relay = cfg
            .relay
            .context("web hosting requires the service relay")?;
        config::read_relay_credential(&self.parent.join(relay.credential_file))
    }

    pub(super) async fn acquire(&self, create: bool) -> Result<(u16, Vec<u8>, bool)> {
        self.post(
            "control",
            serde_json::to_vec(&Control::Acquire { create })?,
            true,
            None,
        )
        .await
    }

    pub async fn call(&self, operation: &Control) -> Result<(u16, Vec<u8>)> {
        let inspection = match operation {
            Control::InspectCarrierHandoff { carrier } => Some(carrier.as_str()),
            _ => None,
        };
        let (status, bytes, _) = self
            .post("control", serde_json::to_vec(operation)?, false, inspection)
            .await?;
        Ok((status, bytes))
    }

    pub async fn manage(
        &self,
        action: &gent_protocol::hosted_mcp::ConnectorAction,
    ) -> Result<String> {
        let (status, bytes, _) = self
            .post("manage", serde_json::to_vec(action)?, false, None)
            .await?;
        match status {
            200 => Ok(serde_json::from_slice(&bytes)?),
            410 => anyhow::bail!("web node is revoked"),
            403 => anyhow::bail!("current cluster configuration authority required"),
            422 => {
                anyhow::bail!("connector URL unavailable or expired; use gent node web rotate NAME")
            }
            _ => anyhow::bail!(
                "web connector management unavailable ({status}); retry when the cluster has an updated online carrier"
            ),
        }
    }

    async fn post(
        &self,
        route: &str,
        bytes: Vec<u8>,
        offer_passive: bool,
        inspection: Option<&str>,
    ) -> Result<(u16, Vec<u8>, bool)> {
        ensure!(
            bytes.len() <= MAX_CONTROL_BYTES,
            "web control exceeds limits"
        );
        let action = match inspection {
            Some(carrier) => OwnerOp::WebHandoffInspectionAdmission {
                node_id: self.node.clone(),
                carrier: carrier.into(),
            },
            None => OwnerOp::WebAdmission {
                node_id: self.node.clone(),
                body_hash: Sha256::digest(&bytes).into(),
            },
        };
        let proof: Admission = serde_json::from_value(owner(&self.parent, action).await?)?;
        let mut request = self
            .http
            .post(
                self.route
                    .destination()?
                    .join(&format!("{}/{route}", self.prefix))?,
            )
            .timeout(Duration::from_secs(if route == "manage" { 40 } else { 12 }))
            .bearer_auth(self.credential()?)
            .header(
                "X-Gent-Web-Admission",
                STANDARD.encode(serde_json::to_vec(&proof)?),
            )
            .header("Content-Type", "application/json")
            .body(bytes);
        if offer_passive {
            request = request
                .header(PASSIVE_HEADER, "1")
                .header(AVAILABILITY_HEADER, availability(&self.parent)?);
        }
        let response = request
            .send()
            .await
            .map_err(|_| TransportUnavailable::Send)?;
        let status = response.status().as_u16();
        let passive = offer_passive && passive_echo(response.headers())?;
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(part) = stream.next().await {
            let part = part.map_err(|_| TransportUnavailable::Read)?;
            ensure!(
                bytes.len() + part.len() <= MAX_CONTROL_BYTES,
                "web checkpoint response too large"
            );
            bytes.extend(part);
        }
        Ok((status, bytes, passive))
    }

    pub async fn required<T: serde::de::DeserializeOwned>(&self, operation: &Control) -> Result<T> {
        let (status, bytes) = self.call(operation).await?;
        ensure!(
            status == 200,
            "web checkpoint operation rejected ({status}); retry the original operation"
        );
        Ok(serde_json::from_slice(&bytes)?)
    }
}
