//! Ordered configuration transport. No network operation holds the Store lock.
//! Migration activation and trusted joining remain separate control-plane work.
use crate::sync::admission::FEATURE;
use crate::{
    access, config,
    store::Store,
    sync::{Relay, bounded},
};
use anyhow::{Context, Result, ensure};
use gent_protocol::configuration_log::{Bootstrap, Commit, Head, MAX_COMMIT_BYTES, Receipt};
use reqwest::StatusCode;

use serde::de::DeserializeOwned;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct OwnStatus {
    node_id: String,
    suspended: bool,
    data_allowed: bool,
    generation: u64,
    sequence: u64,
}

pub struct ConfigurationRelay {
    relay: Relay,
}

pub(crate) async fn service_own_status(
    store: Arc<Mutex<Store>>,
    credential: String,
) -> Result<serde_json::Value> {
    let (relay, node) = access::run(store, "service suspension status", move |s| {
        s.require_owner_credential(&credential)?;
        Ok((
            s.transport_relay
                .clone()
                .context("service suspension status offline")?,
            s.local_node_id().to_owned(),
        ))
    })
    .await?;
    let status = ConfigurationRelay::from_relay(relay)
        .own_status(&node)
        .await?;
    Ok(serde_json::to_value(status)?)
}

impl ConfigurationRelay {
    pub fn open(settings: &config::RelayConfig, home: &Path) -> Result<Self> {
        Ok(Self {
            relay: Relay::open(settings, home)?,
        })
    }

    pub(crate) fn from_relay(relay: Relay) -> Self {
        Self { relay }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, limit: usize) -> Result<Option<T>> {
        let response = self
            .relay
            .client
            .get(
                self.relay
                    .origin
                    .join(&format!("v1/configuration/{path}"))?,
            )
            .send()
            .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        ensure!(
            response.status() == StatusCode::OK,
            "configuration relay read failed ({})",
            response.status()
        );
        Ok(Some(serde_json::from_slice(
            &bounded(response, limit).await?,
        )?))
    }

    async fn own_status(&self, node: &str) -> Result<OwnStatus> {
        ensure!(
            self.relay.service(),
            "node suspension requires a node-bound relay credential"
        );
        let response = self
            .relay
            .client
            .get(self.relay.origin.join("v1/configuration/status")?)
            .header(reqwest::header::CACHE_CONTROL, "no-store")
            .send()
            .await?;
        ensure!(
            response.status() != StatusCode::NOT_FOUND,
            "upgrade the relay to support node suspension"
        );
        ensure!(
            response.status() == StatusCode::OK,
            "service suspension status unavailable ({})",
            response.status()
        );
        ensure!(
            response.headers().get(FEATURE).is_some_and(|v| v == "1"),
            "upgrade the relay to support node suspension"
        );
        let status: OwnStatus = serde_json::from_slice(&bounded(response, 2048).await?)?;
        ensure!(
            status.node_id == node
                && status.sequence <= gent_protocol::configuration_log::MAX_SEQUENCE
                && status.generation <= status.sequence
                && !(status.suspended && status.data_allowed),
            "service suspension status mismatch"
        );
        Ok(status)
    }

    async fn publish(&self, commit: &Commit) -> Result<Option<Receipt>> {
        let policy_write = commit.suspension.is_some() || commit.resume.is_some();
        if policy_write {
            let status = self.own_status(&commit.header.origin).await?;
            if status.sequence != commit.header.previous.sequence {
                return Ok(None);
            }
            ensure!(status.data_allowed, "configuration writer is suspended");
        }
        let response = self
            .relay
            .client
            .put(self.relay.origin.join("v1/configuration/commits")?)
            .json(commit)
            .send()
            .await?;
        if response.status() == StatusCode::CONFLICT {
            return Ok(None);
        }
        ensure!(
            response.status() == StatusCode::OK,
            "configuration relay write failed ({})",
            response.status()
        );
        ensure!(
            !policy_write || response.headers().get(FEATURE).is_some_and(|v| v == "1"),
            "service did not acknowledge suspension enforcement"
        );
        let receipt: Receipt = serde_json::from_slice(&bounded(response, 4096).await?)?;
        ensure!(
            receipt.cluster == commit.header.cluster
                && receipt.origin == commit.header.origin
                && receipt.operation == commit.header.operation
                && receipt.intent == commit.header.intent,
            "configuration retry receipt mismatch"
        );
        if policy_write {
            ensure!(
                gent_crypto::configuration_log::verify(commit)? == receipt,
                "service acknowledged a different policy commit"
            );
        }
        Ok(Some(receipt))
    }

    async fn receive(&self, store: Arc<Mutex<Store>>, sequence: u64) -> Result<Receipt> {
        let commit: Commit = self
            .get(&format!("records/{sequence}"), MAX_COMMIT_BYTES)
            .await?
            .ok_or_else(|| anyhow::anyhow!("configuration log has a history gap"))?;
        ensure!(
            commit.header.previous.sequence + 1 == sequence,
            "configuration record sequence mismatch"
        );
        let generation = commit
            .suspension
            .as_ref()
            .map(|policy| policy.generation)
            .or_else(|| commit.resume.as_ref().map(|_| sequence));
        if let Some(generation) = generation {
            let node = access::run(store.clone(), "configuration identity", |s| {
                Ok(s.local_node_id().to_owned())
            })
            .await?;
            let status = self.own_status(&node).await?;
            ensure!(
                status.sequence >= sequence && status.generation >= generation,
                "service has not confirmed this suspension policy"
            );
            if status.sequence == sequence {
                ensure!(
                    status.generation == generation,
                    "service suspension generation mismatch"
                );
                if let Some(policy) = &commit.suspension {
                    ensure!(
                        status.data_allowed == policy.active(&node),
                        "service suspension status mismatch"
                    );
                }
                if commit
                    .resume
                    .as_ref()
                    .is_some_and(|delta| delta.target == node)
                {
                    ensure!(!status.suspended, "service has not confirmed resumption");
                }
            }
        }
        access::run(store, "configuration commit", move |store| {
            store.accept_configuration_commit(&commit)
        })
        .await
    }

    /// One bounded reconciliation pass, including discovery of a committed
    /// transition for nodes that were offline while migration happened.
    pub async fn sync_once(&self, store: Arc<Mutex<Store>>) -> Result<bool> {
        let Some(mut local) = access::run(store.clone(), "configuration checkpoint", |store| {
            store.configuration_log_head()
        })
        .await?
        else {
            let Some(bootstrap) = self.get::<Bootstrap>("bootstrap", 2048).await? else {
                access::run(store, "configuration discovery", |store| {
                    store.configuration_discovery(true);
                    Ok(())
                })
                .await?;
                return Ok(false);
            };
            access::run(store.clone(), "configuration discovery", |store| {
                store.configuration_discovery(false);
                Ok(())
            })
            .await?;
            ensure!(bootstrap.head.valid(), "invalid configuration bootstrap");
            let Some(commit) = self
                .get::<Commit>(
                    &format!("records/{}", bootstrap.head.sequence + 1),
                    MAX_COMMIT_BYTES,
                )
                .await?
            else {
                return Ok(false);
            };
            ensure!(
                commit.header.cluster == bootstrap.cluster
                    && commit.header.previous == bootstrap.head,
                "configuration migration bootstrap mismatch"
            );
            access::run(store, "configuration migration", move |store| {
                store.accept_configuration_commit(&commit)?;
                Ok(())
            })
            .await?;
            return Ok(true);
        };
        let remote: Head = self
            .get("head", 2048)
            .await?
            .ok_or_else(|| anyhow::anyhow!("configuration log has not been provisioned"))?;
        ensure!(
            remote.valid() && remote.sequence >= local.sequence,
            "configuration service head rolled back"
        );
        let mut progressed = false;
        for _ in 0..8 {
            if local.sequence == remote.sequence {
                break;
            }
            self.receive(store.clone(), local.sequence + 1).await?;
            local = access::run(store.clone(), "configuration checkpoint", |store| {
                store.configuration_log_head()
            })
            .await?
            .ok_or_else(|| anyhow::anyhow!("configuration checkpoint disappeared"))?;
            progressed = true;
        }
        if local.sequence < remote.sequence {
            return Ok(true);
        }
        ensure!(
            local == remote,
            "configuration service head conflicts with the saved checkpoint"
        );
        if let Some(migration) = access::run(store.clone(), "configuration migration", |store| {
            store.configuration_log_migration()
        })
        .await?
        {
            if let Some(receipt) = self.publish(&migration).await? {
                ensure!(
                    self.receive(store, receipt.head.sequence).await? == receipt,
                    "configuration receipt does not match the committed record"
                );
            }
            return Ok(true);
        }
        let pending = access::run(store.clone(), "configuration queue", |store| {
            store.queue_configuration_renewal()?;
            store.configuration_proposals()
        })
        .await?;
        for queued in pending {
            if let Some(receipt) = self
                .get::<Receipt>(&format!("operations/{}", queued.operation), 4096)
                .await?
            {
                let operation = queued.clone();
                let intent = access::run(store.clone(), "configuration retry", move |store| {
                    store.configuration_intent_for(&operation.origin, &operation.id)
                })
                .await?;
                ensure!(
                    receipt.operation == queued.operation && intent == Some(receipt.intent),
                    "configuration receipt has no matching durable intent"
                );
                ensure!(
                    self.receive(store.clone(), receipt.head.sequence).await? == receipt,
                    "configuration receipt does not match the committed record"
                );
            } else {
                let operation = queued.clone();
                if !access::run(store.clone(), "configuration authorization", move |store| {
                    store.validate_configuration_for(&operation)
                })
                .await?
                {
                    progressed = true;
                    continue;
                }
                let candidate =
                    access::run(store.clone(), "configuration proposal", move |store| {
                        store.prepare_configuration_for(&queued)
                    })
                    .await?;
                let Some(receipt) = self.publish(&candidate).await? else {
                    return Ok(true);
                };
                ensure!(
                    self.receive(store.clone(), receipt.head.sequence).await? == receipt,
                    "configuration receipt does not match the committed record"
                );
            }
            progressed = true;
        }
        Ok(progressed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn own_status_stays_available_to_the_suspended_node_and_binds_its_identity() -> Result<()>
    {
        let node = uuid::Uuid::new_v4().to_string();
        let data = serde_json::to_vec(
            &serde_json::json!({"node_id": node, "generation": 7, "sequence": 8, "suspended": true, "data_allowed": false}),
        )?;
        let echo = "X-Gent-Suspension: 1\r\n";
        let (relay, requests) = crate::sync::test_http::service(vec![
            (200, data.clone(), echo),
            (200, data.clone(), echo),
            (200, data, ""),
        ])
        .await;
        let configuration = ConfigurationRelay::from_relay(relay);
        assert!(configuration.own_status(&node).await?.suspended);
        assert!(
            configuration
                .own_status(&uuid::Uuid::new_v4().to_string())
                .await
                .is_err()
        );
        assert!(configuration.own_status(&node).await.is_err());
        assert!(
            requests
                .await?
                .iter()
                .all(|(head, _)| head.starts_with("GET /v1/configuration/status "))
        );
        Ok(())
    }
}
