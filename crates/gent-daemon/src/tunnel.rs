//! Private daemon socket upgrade. Only the initial, local request contains a
//! credential. Terminal traffic never enters the messaging or history APIs.
use anyhow::{Context, Result, ensure};
use gent_protocol::Response;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};
use uuid::Uuid;
pub(crate) mod agent;
pub mod private;
pub use agent::Forwarding;

pub(crate) const PREFIX: &[u8] = b"gent-tunnel/1 ";
pub const MAX_DATA: usize = 16384;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Human,
    ChatNode,
    Chat,
    Reviewer,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Inspect {},
    Disable {},
    Disconnect {
        session: Uuid,
    },
    Set {
        scope: Scope,
        subject: String,
        allow: bool,
    },
    Decide {
        request: Uuid,
        approve: bool,
    },
    Status {},
    Request {},
    Private {},
    Open {
        rows: u16,
        cols: u16,
    },
}

impl Action {
    pub(crate) fn stream(&self) -> bool {
        matches!(self, Self::Open { .. } | Self::Private {})
    }

    pub(crate) fn management(&self) -> bool {
        matches!(
            self,
            Self::Inspect { .. }
                | Self::Disable { .. }
                | Self::Disconnect { .. }
                | Self::Set { .. }
                | Self::Decide { .. }
        )
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub credential: String,
    pub chat: bool,
    pub node: Option<String>,
    pub action: Action,
}

pub async fn connect(home: &Path, request: Request) -> Result<(Value, UnixStream)> {
    let (value, socket, _) = connect_inner(home, request, None).await?;
    Ok((value, socket))
}

/// Only the foreground CLI or attached native connector looks up its agent.
/// Neither the local daemon nor a remote caller can choose the socket path.
pub async fn connect_terminal(
    home: &Path,
    request: Request,
    forward: bool,
) -> Result<(Value, UnixStream, Option<Forwarding>)> {
    ensure!(
        matches!(request.action, Action::Open { .. }),
        "expected a terminal"
    );
    let agent = if forward {
        agent::Source::local().await
    } else {
        None
    };
    connect_inner(home, request, agent).await
}

pub(crate) async fn connect_inner(
    home: &Path,
    request: Request,
    agent: Option<agent::Source>,
) -> Result<(Value, UnixStream, Option<Forwarding>)> {
    crate::recovery::ensure_active(home)?;
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut socket = crate::connection::connect(home, true).await?;
        let mut data = PREFIX.to_vec();
        serde_json::to_writer(&mut data, &request)?;
        data.push(b'\n');
        ensure!(data.len() <= 4096, "shell request too large");
        socket.write_all(&data).await?;
        // Keep any terminal bytes that arrived with the acknowledgement.
        let mut reader = tokio::io::BufReader::new(socket);
        let mut line = Vec::new();
        use tokio::io::AsyncBufReadExt;
        (&mut reader)
            .take(262145)
            .read_until(b'\n', &mut line)
            .await?;
        ensure!(
            line.last() == Some(&b'\n') && line.len() <= 262144,
            "invalid shell response"
        );
        match serde_json::from_slice(&line)? {
            Response::Ok(mut value) => {
                ensure!(reader.buffer().is_empty(), "unexpected early shell output");
                let mut socket = reader.into_inner();
                if request.action.stream() {
                    if matches!(request.action, Action::Private {}) {
                        ensure!(
                            value["private_pipe"] == 1,
                            "update both Gent Shell nodes for private pipes"
                        );
                        socket.write_u8(1).await?;
                        return Ok((value, socket, None));
                    }
                    let supported = value.get("local_agent_v1") == Some(&Value::Bool(true));
                    if let Some(obj) = value.as_object_mut() {
                        obj.remove("local_agent_v1");
                        obj.remove("agent_v1");
                    }
                    if let Some(agent) = agent.filter(|a| supported && a.unchanged()) {
                        socket.write_u8(agent::FORWARD).await?;
                        let (socket, guard) = agent.attach(socket)?;
                        value["ssh_agent_forwarded"] = true.into();
                        return Ok((value, socket, Some(guard)));
                    }
                    socket.write_u8(1).await?;
                    value["ssh_agent_forwarded"] = false.into();
                }
                Ok((value, socket, None))
            }
            Response::Error(e) if e == "invalid request" => {
                anyhow::bail!("update the local daemon for Gent Shell")
            }
            Response::Error(e) => anyhow::bail!("{e}"),
        }
    })
    .await
    .context("shell request timed out")?
}

pub async fn input(write: &mut (impl tokio::io::AsyncWrite + Unpin), data: &[u8]) -> Result<()> {
    ensure!(
        (1..=MAX_DATA).contains(&data.len()),
        "invalid terminal input size"
    );
    let mut bytes = Vec::with_capacity(data.len() + 2);
    bytes.extend_from_slice(&(data.len() as u16).to_be_bytes());
    bytes.extend_from_slice(data);
    write.write_all(&bytes).await?;
    Ok(())
}

pub async fn resize(
    write: &mut (impl tokio::io::AsyncWrite + Unpin),
    rows: u16,
    cols: u16,
) -> Result<()> {
    let mut frame = [0u8; 6];
    frame[2..4].copy_from_slice(&rows.to_be_bytes());
    frame[4..].copy_from_slice(&cols.to_be_bytes());
    write.write_all(&frame).await?;
    Ok(())
}

pub enum Output {
    Bytes(Vec<u8>),
    Exit(u32),
}

pub async fn output(read: &mut (impl tokio::io::AsyncRead + Unpin)) -> Result<Output> {
    let len = read.read_u16().await.context("Gent Shell disconnected")? as usize;
    if len == 0 {
        return Ok(Output::Exit(read.read_u32().await?));
    }
    ensure!(len <= MAX_DATA, "invalid terminal output size");
    let mut data = vec![0; len];
    read.read_exact(&mut data).await?;
    Ok(Output::Bytes(data))
}
