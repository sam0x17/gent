//! Local calls can enqueue or deliver data without crossing a network stream.
use crate::{store::Store, sync::admission};
use anyhow::Result;
use gent_protocol::{AgentOp, OwnerOp, Request};
use std::sync::{Arc, Mutex};

pub(super) async fn check(store: Arc<Mutex<Store>>, request: &Request) -> Result<()> {
    let logical_node = match request {
        Request::HostedAgent {
            action: AgentOp::Identity,
            ..
        }
        | Request::Agent {
            action: AgentOp::Identity,
            ..
        } => return Ok(()),
        Request::HostedAgent { node_id, .. } => Some(node_id),
        Request::Agent { .. } | Request::DashboardDelegate { .. } => None,
        Request::Owner { action, .. } => match action {
            OwnerOp::WebCheckpoint { node_id }
            | OwnerOp::WebDeliveryDemand { node_id }
            | OwnerOp::WebDeliveryChecked { node_id, .. } => Some(node_id),
            OwnerOp::HumanInbox { .. }
            | OwnerOp::SecretEntry { .. }
            | OwnerOp::SecretDeliver { .. }
            | OwnerOp::SecretTransfer { .. }
            | OwnerOp::DashboardClick { .. }
            | OwnerOp::DashboardRefresh { .. }
            | OwnerOp::WorkReconcile { .. }
            | OwnerOp::WakeSpawnPending { .. }
            | OwnerOp::WakeSpawnClaim { .. }
            | OwnerOp::WakePendingAgents { .. }
            | OwnerOp::WakeDirectTurnInputs { .. }
            | OwnerOp::NotificationPut { .. }
            | OwnerOp::NotificationPending { .. } => None,
            _ => return Ok(()),
        },
        Request::HostedStatus { .. } => return Ok(()),
    };
    // The online check requires the current suspension generation. With that
    // generation installed, the transaction resolves recipients, attachments,
    // and inbox entries against signed policy before exposing or queuing data.
    admission::local_data(store, logical_node.into_iter().cloned().collect()).await
}

pub(super) async fn identity(
    store: Arc<Mutex<Store>>,
    request: Request,
    deadline: tokio::time::Instant,
) -> Result<gent_protocol::Response> {
    let participants = match &request {
        Request::HostedAgent {
            node_id,
            action: AgentOp::Identity,
            ..
        } => vec![node_id.clone()],
        Request::Agent {
            action: AgentOp::Identity,
            ..
        } => vec![],
        _ => anyhow::bail!("expected identity request"),
    };
    // Reserve part of the socket deadline for local authentication after an
    // unavailable service. Only successful admission can take the heartbeat path.
    let confirmed = matches!(
        tokio::time::timeout_at(
            deadline - std::time::Duration::from_secs(2),
            admission::local_data(store.clone(), participants)
        )
        .await,
        Ok(Ok(()))
    );
    crate::access::run(store, "identity", move |s| {
        if confirmed {
            Ok(s.handle(request))
        } else {
            s.identity_metadata(&request)
                .map(gent_protocol::Response::Ok)
        }
    })
    .await
}
