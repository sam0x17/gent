//! Owner-initiated trigger management on one native host. The peer protocol
//! carries neither the local owner's credential nor arbitrary daemon requests.
use super::*;
use gent_protocol::{
    OwnerOp, Request, Response,
    wake_schedule::{Action, Schedule},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub(super) const ALPN: &[u8] = b"gent/wake-triggers/1";
const HEADER: usize = 1024;
// Includes escaped prompt/context bytes and the largest management page.
const FRAME: usize = 256 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pin {
    pub(crate) checkpoint: [u8; 32],
    pub(crate) requester: String,
    pub(crate) node: String,
    pub(crate) chat: Option<(Uuid, u64)>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Call {
    List {
        after: Option<String>,
    },
    Set {
        name: String,
        prompt: String,
        schedule: Schedule,
        action: Action,
    },
    Remove {
        name: String,
    },
}

impl TryFrom<OwnerOp> for Call {
    type Error = anyhow::Error;

    fn try_from(action: OwnerOp) -> Result<Self> {
        Ok(match action {
            OwnerOp::WakeTriggers { after, .. } => Self::List { after },
            OwnerOp::SetWakeTrigger {
                name,
                prompt,
                schedule,
                action,
                ..
            } => Self::Set {
                name,
                prompt,
                schedule,
                action,
            },
            OwnerOp::RemoveWakeTrigger { name, .. } => Self::Remove { name },
            _ => anyhow::bail!("invalid trigger operation"),
        })
    }
}

pub(super) async fn serve(conn: &Connection, store: SharedStore) -> Result<()> {
    loop {
        let (mut send, mut recv) =
            tokio::time::timeout(Duration::from_secs(30), conn.accept_bi()).await??;
        tokio::time::timeout(OPERATION, async {
            let mut len = [0; 4];
            recv.read_exact(&mut len).await?;
            let pin: Pin =
                serde_json::from_slice(&quic::read_frame(&mut recv, len, HEADER).await?)?;
            let endpoint = conn.remote_id();
            let preflight = pin.clone();
            local(store.clone(), move |s| {
                s.check_trigger_peer(endpoint, &preflight)
            })
            .await?;
            admission::direct(store.clone(), endpoint, vec![pin.node.clone()]).await?;
            send.write_all(&[1]).await?;
            let call: Call = serde_json::from_slice(&recv.read_to_end(FRAME).await?)?;
            admission::direct(store.clone(), endpoint, vec![pin.node.clone()]).await?;
            let result = local(store.clone(), move |s| {
                s.serve_trigger(endpoint, &pin, call)
            })
            .await;
            // Keep local database and authentication diagnostics on the host.
            let bytes = serde_json::to_vec(&result.ok())?;
            ensure!(bytes.len() <= FRAME, "trigger response too large");
            send.write_all(&bytes).await?;
            send.finish()?;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
    }
}

enum Destination {
    Local(Value),
    Remote(Arc<Direct>, EndpointAddr, Pin, Box<Call>),
}

pub(crate) async fn route(
    store: SharedStore,
    credential: String,
    action: OwnerOp,
) -> Result<Value> {
    let owner = credential.clone();
    let destination = local(store.clone(), move |s| {
        let (node, agent) = match &action {
            OwnerOp::WakeTriggers { node, .. } => (node.as_deref(), None),
            OwnerOp::SetWakeTrigger { agent, .. } | OwnerOp::RemoveWakeTrigger { agent, .. } => (
                None,
                Some(Uuid::parse_str(agent).context("invalid trigger chat ID")?),
            ),
            _ => anyhow::bail!("invalid trigger operation"),
        };
        let Some((pin, address)) = s.trigger_target(&owner, node, agent)? else {
            return match s.handle(Request::Owner {
                credential: owner,
                action,
            }) {
                Response::Ok(value) => Ok(Destination::Local(value)),
                Response::Error(message) => anyhow::bail!("{message}"),
            };
        };
        let direct = s
            .board_transport
            .upgrade()
            .context("trigger host unavailable: direct transport is offline")?;
        Ok(Destination::Remote(
            direct,
            address,
            pin,
            Box::new(action.try_into()?),
        ))
    })
    .await?;
    let (direct, address, pin, call) = match destination {
        Destination::Local(value) => return Ok(value),
        Destination::Remote(direct, address, pin, call) => (direct, address, pin, call),
    };

    let endpoint = address.id;
    let recheck = || {
        let pin = pin.clone();
        let owner = credential.clone();
        local(store.clone(), move |s| {
            let current = s.trigger_target(&owner, Some(&pin.node), pin.chat.map(|c| c.0))?;
            ensure!(
                current.is_some_and(|(p, a)| p == pin && a.id == endpoint),
                "trigger route changed; refresh the trigger list"
            );
            Ok(())
        })
    };
    tokio::time::timeout(OPERATION, async {
        let conn = direct
            .primary_pull_connection(&direct.triggers, address, ALPN, 8)
            .await
            .context("trigger host is offline, unreachable, or does not support remote triggers")?;
        let (mut send, mut recv) = conn.open_bi().await.context("trigger host unavailable")?;
        admission::direct(store.clone(), endpoint, vec![pin.node.clone()]).await?;
        let header = serde_json::to_vec(&pin)?;
        ensure!(header.len() <= HEADER, "trigger header too large");
        quic::write_frame(&mut send, &header).await?;
        let mut ready = [0];
        recv.read_exact(&mut ready)
            .await
            .context("trigger host unavailable or route authorization changed")?;
        ensure!(ready == [1], "trigger host declined the route");
        recheck().await?;
        admission::direct(store.clone(), endpoint, vec![pin.node.clone()]).await?;
        let bytes = serde_json::to_vec(&call)?;
        ensure!(bytes.len() <= FRAME, "trigger request too large");
        send.write_all(&bytes).await?;
        send.finish()?;
        let receipt = recv
            .read_to_end(FRAME)
            .await
            .context("trigger result unconfirmed; refresh the trigger list")?;
        recheck().await?;
        serde_json::from_slice::<Option<Value>>(&receipt)?
            .context("trigger host rejected the request; check the schedule, host and permissions")
    })
    .await
    .context("trigger host timed out; refresh the trigger list")?
}
