//! One private local RPC upgrades to one authenticated, live QUIC stream.
//! Never queue or replay a terminal. Every grant is checked at the destination.
use super::*;
use crate::tunnel::{Action, Request, agent};
use gent_protocol::Response;
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::OwnedSemaphorePermit,
};
use uuid::Uuid;
mod pty;
mod route;
use route::Route;

pub(super) const ALPN: &[u8] = b"gent/tunnel/1";
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pin {
    pub(crate) source: String,
    pub(crate) node: String,
    pub(crate) checkpoint: [u8; 32],
    pub(crate) chat: Option<(Uuid, u64)>,
}

#[derive(Clone)]
struct Peer {
    id: EndpointId,
    helper: Option<HelperPeer>,
    pin: Pin,
}

// Only the monitor of a successfully opened stream can select Established.
// A new operation on the same connection still needs full admission.
enum Check {
    Initiate(Request),
    Accept(Action),
    Established(Option<Request>),
}

impl Peer {
    async fn admit(&self, store: SharedStore) -> Result<()> {
        let mut nodes = vec![self.pin.node.clone()];
        if let Some(h) = &self.helper {
            nodes.push(h.helper_node().into())
        }
        admission::direct(store, self.id, nodes).await
    }

    async fn verify(&self, store: SharedStore, conn: &Connection, check: Check) -> Result<Value> {
        let direct = selected_ip(conn);
        let peer = self.clone();
        local(store, move |s| {
            let pin = &peer.pin;
            let request = match &check {
                Check::Initiate(req) | Check::Established(Some(req)) => Some(req),
                Check::Accept(_) | Check::Established(None) => None,
            };
            if let Some(h) = &peer.helper {
                let remote = if request.is_some() {
                    &pin.node
                } else {
                    &pin.source
                };
                authorize_session_path(s, h, remote, direct)?;
            }
            if let Some(req) = request {
                let (current, target) = s.tunnel_target(req)?;
                ensure!(
                    current == *pin && target.id() == peer.id,
                    "shell destination changed"
                );
                if peer.helper.is_none() && matches!(check, Check::Initiate(_)) {
                    ensure!(
                        matches!(target, NativeTarget::Advertised(_)),
                        "direct address expired"
                    )
                }
                Ok(Value::Null)
            } else if let Check::Accept(action) = check {
                s.accept_tunnel(peer.id, peer.helper.is_some(), pin, &action)
            } else {
                s.verify_active_terminal(peer.id, pin)?;
                Ok(Value::Null)
            }
        })
        .await
    }

    async fn monitor(
        &self,
        store: SharedStore,
        conn: &Connection,
        req: Option<&Request>,
        permit: OwnedSemaphorePermit,
    ) -> Result<()> {
        let mut online = Instant::now() + Duration::from_secs(30);
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            ensure!(!permit.semaphore().is_closed(), "daemon stopping");
            self.verify(store.clone(), conn, Check::Established(req.cloned()))
                .await?;
            if Instant::now() >= online {
                tokio::time::timeout(OPERATION, self.admit(store.clone())).await??;
                online = Instant::now() + Duration::from_secs(30);
            }
        }
    }
}

async fn slot(store: SharedStore) -> Result<OwnedSemaphorePermit> {
    local(store, |s| {
        s.tunnel_slots
            .clone()
            .try_acquire_owned()
            .context("no free Gent Shell sessions")
    })
    .await
}

async fn inbound(
    conn: Connection,
    store: SharedStore,
    helper: Option<HelperPeer>,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<()> {
    let start = async {
        let mut len = [0; 4];
        recv.read_exact(&mut len).await?;
        let (pin, action): (Pin, Action) =
            serde_json::from_slice(&quic::read_frame(&mut recv, len, 4096).await?)?;
        let peer = Peer {
            id: conn.remote_id(),
            pin,
            helper,
        };
        peer.admit(store.clone()).await?;
        let result = peer
            .verify(store.clone(), &conn, Check::Accept(action.clone()))
            .await;
        let mut open = None;
        let response = match result {
            Ok(mut value) => {
                if action.stream() {
                    if matches!(action, Action::Private {}) {
                        value["private_pipe"] = 1.into();
                    } else {
                        value["agent_v1"] = true.into();
                    }
                    open = Some((peer, slot(store.clone()).await?, action));
                }
                Response::Ok(value)
            }
            // Keep local configuration and database diagnostics private.
            Err(_) => Response::Error("declined".into()),
        };
        quic::write_frame(&mut send, &serde_json::to_vec(&response)?).await?;
        let forward = if open.is_some() {
            agent::confirmed(recv.read_u8().await?)?
        } else {
            false
        };
        Ok::<_, anyhow::Error>((open, forward))
    };
    let (open, forward) = tokio::time::timeout(TIMEOUT, start).await??;
    let Some((peer, permit, action)) = open else {
        send.finish()?;
        let _ = tokio::time::timeout(OPERATION, send.stopped()).await;
        return Ok(());
    };
    let ticket = peer.clone();
    let launch = action.clone();
    let mut cancelled = local(store.clone(), move |s| {
        s.track_terminal(ticket.id, ticket.helper.is_some(), ticket.pin, launch)
    })
    .await?;
    tokio::select! {
        biased;
        _=&mut cancelled=>Ok(()),
        result=run_stream(action,forward,&mut send,&mut recv)=>result,
        r=peer.monitor(store,&conn,None,permit)=>r,
        _=conn.closed()=>Ok(())
    }
}

async fn run_stream(
    action: Action,
    forward: bool,
    send: &mut SendStream,
    recv: &mut RecvStream,
) -> Result<()> {
    match action {
        Action::Private {} if !forward => {
            crate::tunnel::private::serve(recv, send).await?;
            send.finish()?;
        }
        Action::Open { rows, cols } if forward => {
            agent::host(
                tokio::io::join(recv, &mut *send),
                |stream, path| async move {
                    let (read, write) = tokio::io::split(stream);
                    pty::Terminal::start(rows, cols, Some(path))
                        .await?
                        .run(write, read)
                        .await
                },
            )
            .await?;
        }
        Action::Open { rows, cols } => {
            pty::Terminal::start(rows, cols, None)
                .await?
                .run(&mut *send, recv)
                .await?;
            send.finish()?;
        }
        _ => anyhow::bail!("invalid stream"),
    }
    let _ = tokio::time::timeout(OPERATION, send.stopped()).await;
    Ok(())
}

pub(super) async fn serve(conn: Connection, store: SharedStore, helper: Option<HelperPeer>) {
    conn.set_max_concurrent_bi_streams(8u32.into());
    let mut active = JoinSet::new();
    loop {
        tokio::select! {
            Some(_)=active.join_next(),if !active.is_empty()=>{},
            streams=conn.accept_bi(),if active.len()<8=>{
                let Ok((send,recv))=streams else {break};
                active.spawn(inbound(conn.clone(),store.clone(),helper.clone(),send,recv));
            }
            _=tokio::time::sleep(Duration::from_secs(30)),if active.is_empty()=>break,
        }
    }
    conn.close(0u32.into(), b"shell ended");
}

struct Open {
    peer: Peer,
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
    permit: OwnedSemaphorePermit,
    req: Request,
}

async fn initiate(store: SharedStore, bytes: &[u8]) -> Result<(Value, Option<Open>)> {
    ensure!(bytes.len() <= 4096, "oversized shell request");
    let req: Request = serde_json::from_slice(bytes).context("invalid Gent Shell request")?;
    if req.node.is_none() {
        let value = local(store, move |s| s.local_tunnels(&req)).await?;
        return Ok((value, None));
    }
    let request = req.clone();
    let (direct, pin, target) = local(store.clone(), move |s| {
        let (pin, target) = s.tunnel_target(&request)?;
        Ok((
            s.board_transport
                .upgrade()
                .context("direct transport offline")?,
            pin,
            target,
        ))
    })
    .await?;
    let permit = if req.action.stream() {
        Some(slot(store.clone()).await?)
    } else {
        None
    };
    let route = Route::dial(&direct, store.clone(), target).await?;
    let description = route.description();
    let Route { conn, helper } = route;
    let peer = Peer {
        id: conn.remote_id(),
        pin,
        helper,
    };
    peer.admit(store.clone()).await?;
    peer.verify(store.clone(), &conn, Check::Initiate(req.clone()))
        .await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    let header = serde_json::to_vec(&(&peer.pin, &req.action))?;
    quic::write_frame(&mut send, &header).await?;
    let mut len = [0; 4];
    recv.read_exact(&mut len)
        .await
        .context("shell host unavailable")?;
    let response = quic::read_frame(&mut recv, len, 256 * 1024).await?;
    peer.verify(store, &conn, Check::Initiate(req.clone()))
        .await?;
    let mut value = match serde_json::from_slice(&response)? {
        Response::Error(_) => anyhow::bail!(
            "destination declined the shell operation, check Permissions and the registered identity"
        ),
        Response::Ok(value) => value,
    };
    ensure!(value.is_object(), "invalid shell result");
    if matches!(req.action, Action::Open { .. }) {
        value["local_agent_v1"] = (value["agent_v1"] == true).into();
    }
    value["route"] = description;
    value["node"] = json!(peer.pin.node);
    Ok((
        value,
        permit.map(|permit| Open {
            peer,
            conn,
            send,
            recv,
            permit,
            req,
        }),
    ))
}

pub(crate) async fn local_rpc(
    mut stream: BufReader<UnixStream>,
    store: SharedStore,
    bytes: &[u8],
) -> Result<()> {
    let (response, open) = match tokio::time::timeout(TIMEOUT, initiate(store.clone(), bytes)).await
    {
        Ok(Ok((v, session))) => (Response::Ok(v), session),
        Ok(Err(e)) => (Response::Error(e.to_string()), None),
        Err(_) => (
            Response::Error("Gent Shell connection timed out".into()),
            None,
        ),
    };
    let mut bytes = serde_json::to_vec(&response)?;
    bytes.push(b'\n');
    tokio::time::timeout(OPERATION, stream.write_all(&bytes)).await??;
    let Some(Open {
        peer,
        conn,
        mut send,
        mut recv,
        permit,
        req,
    }) = open
    else {
        return Ok(());
    };
    let mode = tokio::time::timeout(OPERATION, stream.read_u8()).await??;
    agent::confirmed(mode)?;
    send.write_u8(mode).await?;
    let (mut r, mut w) = tokio::io::split(stream);
    tokio::select! {
        result=tokio::io::copy(&mut r,&mut send)=>{result?;},
        result=tokio::io::copy(&mut recv,&mut w)=>{result?;},
        result=peer.monitor(store,&conn,Some(&req),permit)=>result?,
    }
    Ok(())
}
