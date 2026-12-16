use super::{
    Endpoint,
    diagnostics::{Cause, Stage, report},
};
use anyhow::{Context, Result, ensure};
use axum::{Router, body::Body, http::Request};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{Sink, SinkExt, StreamExt};
use gent_protocol::hosted_mcp::{self as protocol, Frame, HttpRequest, HttpResponse};
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::mpsc,
    task::JoinSet,
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use tower::ServiceExt;

pub(super) async fn run(
    endpoint: &Endpoint,
    destination: &super::Destination,
    token: String,
    app: Router,
    connected: Arc<AtomicBool>,
    shutdown: tokio_util::sync::CancellationToken,
    session: Option<Arc<crate::web::failover::Session>>,
) -> Result<()> {
    let selected = endpoint.route.destination()?;
    destination.dialing(&selected);
    let mut url = selected.join(&endpoint.connect_path)?;
    url.set_scheme(if selected.scheme() == "https" {
        "wss"
    } else {
        "ws"
    })
    .map_err(|_| anyhow::anyhow!("invalid hosted scheme"))?;
    let mut request = url.as_str().into_client_request()?;
    let home = session
        .as_ref()
        .map_or(endpoint.home.as_path(), |s| s.authority_home());
    let revision = crate::web::authority_revision(home).await?;
    request
        .headers_mut()
        .insert("x-gent-revision", revision.to_string().parse()?);
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse()?);
    if let Some(session) = &session {
        request
            .headers_mut()
            .insert("x-gent-web-management", "1".parse()?);
        request
            .headers_mut()
            .insert("x-gent-web-epoch", session.epoch.to_string().parse()?);
        if session.passive {
            request
                .headers_mut()
                .insert(protocol::PASSIVE_HEADER, "1".parse()?);
        }
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(protocol::MAX_WIRE_BYTES))
        .max_frame_size(Some(protocol::MAX_WIRE_BYTES));
    let (mut socket, response) = timeout(
        Duration::from_secs(10),
        connect_async_with_config(request, Some(config), true),
    )
    .await
    .context("hosted MCP connection timed out")??;
    let passive = session.as_ref().is_some_and(|s| s.passive);
    ensure!(
        passive == crate::web::failover::passive_echo(response.headers())?,
        "bridge did not confirm passive web carrier"
    );
    let ready = timeout(Duration::from_secs(10), socket.next())
        .await?
        .context("hosted MCP handshake ended")??;
    ensure!(
        matches!(
            parse(ready)?,
            Frame::Ready {
                version: protocol::VERSION
            }
        ),
        "unsupported hosted MCP protocol"
    );
    connected.store(true, Ordering::Release);
    let stop = shutdown.child_token();
    let serving = serve(socket, &endpoint.host, app, stop.clone(), session, passive);
    tokio::pin!(serving);
    tokio::select! {
        result = &mut serving => result,
        _ = endpoint.route.changed(&selected) => {
            // Finish requests already accepted by the old socket before reconnecting.
            stop.cancel();
            serving.await
        }
    }
}

async fn serve(
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    host: &str,
    app: Router,
    shutdown: tokio_util::sync::CancellationToken,
    session: Option<Arc<crate::web::failover::Session>>,
    passive: bool,
) -> Result<()> {
    let (mut writer, mut reader) = socket.split();
    let (responses, mut completed) = mpsc::channel(protocol::MAX_IN_FLIGHT);
    let mut tasks = JoinSet::new();
    let mut seen = BTreeSet::new();
    let mut draining = false;
    let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_received = Instant::now();
    loop {
        // Rotate bounded duplicate tracking only after every accepted response
        // has reached the socket. Discovery traffic cannot abort an active turn.
        if draining && tasks.is_empty() && completed.is_empty() {
            timeout(Duration::from_secs(5), writer.close()).await??;
            return Ok(());
        }
        tokio::select! {
            _ = shutdown.cancelled(), if !draining => { draining = true; },
            message=reader.next()=> {
                let message=message.context("hosted MCP connection ended")??;
                last_received=Instant::now();
                match &message {
                    Message::Text(text) if passive && text.as_str()==protocol::PROBE=>{
                        write(&mut writer, protocol::ALIVE.into(), passive).await?;
                        continue;
                    }
                    Message::Text(text) if text.as_str()==protocol::PONG=>continue,
                    Message::Ping(_)|Message::Pong(_)=>continue,
                    Message::Close(_)=>{
                        if !draining && !shutdown.is_cancelled() {
                            report(Stage::Socket, Cause::Disconnected, None, None);
                        }
                        return Ok(());
                    }
                    _=>{},
                }
                let frame = parse(message)?;
                let id = match &frame {
                    Frame::Request(request) if request.valid() => request.id.clone(),
                    Frame::Manage { id, action } if session.is_some() && protocol::valid_id(id) && action.valid() => id.clone(),
                    _ => anyhow::bail!("invalid hosted request"),
                };
                ensure!(!seen.contains(&id),"repeated hosted request ID");
                if draining || tasks.len()>=protocol::MAX_IN_FLIGHT {
                    let response=failure(id,503,"Gent gateway is busy; retry identical tool arguments");
                    report(Stage::Admission, if draining { Cause::Draining } else { Cause::Busy }, Some(503), None);
                    send_response(&mut writer, response, passive).await?;
                    continue;
                }
                seen.insert(id.clone());
                draining=seen.len()>=4096;
                let app=app.clone();
                let host=host.to_owned();
                let sender=responses.clone();
                let session=session.clone();
                tasks.spawn(async move {
                    let response = handle(id, frame, app, &host, session.as_deref()).await;
                    if let Err(error) = sender.send(response).await {
                        report(Stage::Send, Cause::Disconnected, None, Some(error.0.status));
                    }
                });
            },
            Some(response)=completed.recv()=>send_response(&mut writer, response, passive).await?,
            Some(result)=tasks.join_next(), if !tasks.is_empty()=>{
                if result.is_err() {
                    report(Stage::Task, Cause::Interrupted, None, None);
                }
            },
            _=heartbeat.tick(), if !passive=> {
                ensure!(last_received.elapsed()<Duration::from_secs(60),"hosted MCP heartbeat timed out");
                writer.send(Message::Text(protocol::PING.into())).await?;
            },
        }
    }
}

async fn send_response(
    writer: &mut (impl Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
    response: HttpResponse,
    passive: bool,
) -> Result<()> {
    let status = response.status;
    let text = serde_json::to_string(&Frame::Response(response))?;
    write(writer, text.into(), passive)
        .await
        .inspect_err(|error| {
            report(Stage::Send, Cause::classify(error), None, Some(status));
        })
}

// A stalled downstream write cannot hold the socket reader past the bridge's
// liveness probe. Failing the connection lets the bridge invite a standby.
async fn write(
    writer: &mut (impl Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
    text: tokio_tungstenite::tungstenite::Utf8Bytes,
    passive: bool,
) -> Result<()> {
    let sending = writer.send(Message::Text(text));
    if passive {
        timeout(Duration::from_secs(1), sending).await??;
    } else {
        sending.await?;
    }
    Ok(())
}

fn parse(message: Message) -> Result<Frame> {
    match message {
        Message::Text(text) => serde_json::from_str(&text),
        Message::Binary(bytes) => serde_json::from_slice(&bytes),
        _ => anyhow::bail!("invalid hosted frame"),
    }
    .map_err(|_| anyhow::anyhow!("invalid hosted frame"))
}

fn failure(id: String, status: u16, message: &str) -> HttpResponse {
    HttpResponse {
        id,
        status,
        headers: vec![
            ("content-type".into(), "text/plain; charset=utf-8".into()),
            ("cache-control".into(), "no-store".into()),
        ],
        body_base64: STANDARD.encode(message),
    }
}

// Keep progress outside the timed future so a deadline still identifies the
// operation that was pending. A local reply can precede a failed checkpoint.
struct Progress {
    stage: Stage,
    local_status: Option<u16>,
    finished: bool,
}

impl Progress {
    fn new() -> Self {
        Self {
            stage: Stage::Grant,
            local_status: None,
            finished: false,
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        // Losing the socket or grant can drop the JoinSet before timeout
        // returns. No HTTP response is known to have reached the bridge.
        if !self.finished {
            report(self.stage, Cause::Interrupted, None, self.local_status);
        }
    }
}

async fn handle(
    id: String,
    frame: Frame,
    app: Router,
    host: &str,
    session: Option<&crate::web::failover::Session>,
) -> HttpResponse {
    let mut progress = Progress::new();
    let operation = Box::pin(async {
        if let Frame::Manage { action, .. } = frame {
            progress.stage = Stage::Management;
            let session = session.context("portable carrier required")?;
            let result = session.connector(action).await;
            return Ok(match result {
                Ok(value) => HttpResponse {
                    id: id.clone(),
                    status: 200,
                    headers: vec![
                        ("content-type".into(), "application/json".into()),
                        ("cache-control".into(), "no-store".into()),
                    ],
                    body_base64: STANDARD.encode(serde_json::to_vec(&value)?),
                },
                Err(error) if error.to_string().contains("connector URL expired") => {
                    failure(id.clone(), 422, "connector URL expired")
                }
                Err(_) => failure(id.clone(), 503, "connector management pending"),
            });
        }
        let Frame::Request(request) = frame else {
            anyhow::bail!("invalid hosted request")
        };
        dispatch(
            app,
            host,
            request,
            &mut progress,
            session.map(|s| checkpoint_after_files(|| s.flush())),
        )
        .await
    });
    let serving = async {
        match session {
            Some(session) => session.work(operation).await,
            None => operation.await,
        }
    };
    let result = timeout(Duration::from_secs(protocol::REQUEST_SECONDS - 2), serving)
        .await
        .unwrap_or_else(|elapsed| Err(elapsed.into()));
    finish(id, progress, result, report)
}

fn finish(
    id: String,
    mut progress: Progress,
    result: Result<HttpResponse>,
    notify: impl FnOnce(Stage, Cause, Option<u16>, Option<u16>),
) -> HttpResponse {
    progress.finished = true;
    match result {
        Ok(response) => {
            if response.status >= 400 {
                let stage = if progress.stage == Stage::Management {
                    Stage::Management
                } else {
                    Stage::Dispatch
                };
                notify(stage, Cause::Http, Some(response.status), None);
            }
            response
        }
        Err(error) => {
            notify(
                progress.stage,
                Cause::classify(&error),
                Some(502),
                progress.local_status,
            );
            failure(
                id,
                502,
                "Gent could not return this result; retain the original request ID and check status before repeating work",
            )
        }
    }
}

// The normal file worker runs independently of this request. Keep the
// original response while *only* checkpoint publication waits for it. The
// outer request deadline and live carrier grant still apply to every attempt.
async fn checkpoint_after_files<F: Future<Output = Result<()>>>(
    mut flush: impl FnMut() -> F,
) -> Result<()> {
    for millis in [250, 500, 1000, 2000] {
        match flush().await {
            Err(e) if e.is::<gent_daemon::hosted::PendingFileUpload>() => {
                tokio::time::sleep(Duration::from_millis(millis)).await;
            }
            result => return result,
        }
    }
    flush().await
}

async fn dispatch(
    app: Router,
    host: &str,
    input: HttpRequest,
    progress: &mut Progress,
    checkpoint: Option<impl Future<Output = Result<()>>>,
) -> Result<HttpResponse> {
    progress.stage = Stage::Dispatch;
    let response = local_response(app, host, input, progress).await?;
    if let Some(checkpoint) = checkpoint {
        progress.stage = Stage::Checkpoint;
        checkpoint.await?;
    }
    Ok(response)
}

async fn local_response(
    app: Router,
    host: &str,
    input: HttpRequest,
    progress: &mut Progress,
) -> Result<HttpResponse> {
    ensure!(input.valid(), "invalid hosted request");
    let bytes = STANDARD
        .decode(&input.body_base64)
        .context("invalid hosted body")?;
    ensure!(
        bytes.len() <= protocol::MAX_BODY_BYTES,
        "hosted body too large"
    );
    let mut request = Request::builder()
        .method(input.method.as_str())
        .uri(&input.path)
        .header("host", host);
    for (key, value) in input.headers {
        request = request.header(key, value);
    }
    let response = app.oneshot(request.body(Body::from(bytes))?).await?;
    let status = response.status().as_u16();
    progress.stage = Stage::Response;
    progress.local_status = Some(status);
    let headers = response
        .headers()
        .iter()
        .filter(|(key, _)| protocol::response_header(key.as_str()))
        .map(|(k, v)| Ok((k.as_str().to_owned(), v.to_str()?.to_owned())))
        .collect::<Result<Vec<_>>>()?;
    let bytes = axum::body::to_bytes(response.into_body(), protocol::MAX_BODY_BYTES).await?;
    if status == 200 && internal_rpc_error(&bytes) {
        report(Stage::Response, Cause::RpcInternalError, Some(status), None);
    }
    let response = HttpResponse {
        id: input.id,
        status,
        headers,
        body_base64: STANDARD.encode(bytes),
    };
    ensure!(response.valid(), "invalid hosted response");
    Ok(response)
}

// A local JSON-RPC internal error can travel over HTTP 200. Only inspect
// small envelopes and ignore the ID, error message, data and result.
fn internal_rpc_error(bytes: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Envelope<'a> {
        jsonrpc: &'a str,
        error: RpcError,
    }
    #[derive(serde::Deserialize)]
    struct RpcError {
        code: i32,
    }
    bytes.len() <= 8192
        && serde_json::from_slice::<Envelope<'_>>(bytes)
            .is_ok_and(|reply| reply.jsonrpc == "2.0" && reply.error.code == -32603)
}

#[cfg(test)]
mod failure_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use tokio::{net::TcpListener, sync::Notify};
    use tokio_tungstenite::{accept_async, connect_async};

    #[tokio::test]
    async fn passive_reader_answers_probes_while_a_hosted_call_waits() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let app = Router::new().route(
            "/mcp",
            post({
                let entered = entered.clone();
                let release = release.clone();
                move || async move {
                    entered.notify_one();
                    release.notified().await;
                    "response"
                }
            }),
        );
        let bridge = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let id = uuid::Uuid::new_v4().to_string();
            let request = Frame::Request(HttpRequest {
                id: id.clone(),
                method: "POST".into(),
                path: "/mcp".into(),
                headers: vec![],
                body_base64: String::new(),
            });
            socket
                .send(Message::Text(
                    serde_json::to_string(&request).unwrap().into(),
                ))
                .await
                .unwrap();
            entered.notified().await;
            for _ in 0..2 {
                socket
                    .send(Message::Text(protocol::PROBE.into()))
                    .await
                    .unwrap();
                assert_eq!(
                    socket.next().await.unwrap().unwrap(),
                    Message::Text(protocol::ALIVE.into())
                );
            }
            release.notify_one();
            let Frame::Response(response) = parse(socket.next().await.unwrap().unwrap()).unwrap()
            else {
                panic!("missing hosted response")
            };
            assert_eq!(response.id, id);
            assert_eq!(response.status, 200);
            socket.close(None).await.unwrap();
        };
        let native = async {
            let (socket, _) = connect_async(url).await.unwrap();
            serve(socket, "localhost", app, Default::default(), None, true)
                .await
                .unwrap();
        };
        timeout(Duration::from_secs(3), async {
            tokio::join!(bridge, native)
        })
        .await
        .unwrap();
    }
}
