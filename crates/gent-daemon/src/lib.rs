//! Native daemon with local agent RPC and encrypted configuration/message sync.
mod access;
pub mod backend;
pub mod config;
pub mod configuration_log;
mod connection;
pub mod encrypted;
pub mod entitlements;
pub mod file_objects;
pub mod file_transport;
pub mod hosted;
pub mod invitation_transport;
pub mod machine;
pub mod messages;
pub mod pairing;
mod receive;
pub mod recovery;
pub mod release_channel;
pub mod replica;
mod rpc_admission;
mod runtime;
pub mod shutdown;
mod storage;
pub use receive::receive_file;
pub mod store;
pub mod sync;
pub mod tunnel;

use anyhow::{Context, Result, ensure};
use gent_protocol::{MAX_FRAME_BYTES, Request, Response};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{OwnedSemaphorePermit, Semaphore},
};

pub async fn request(home: &Path, request: Request) -> Result<serde_json::Value> {
    recovery::ensure_active(home)?;
    let timeout = if matches!(
        &request,
        Request::Owner {
            action: gent_protocol::OwnerOp::HistoryImport { .. }
                | gent_protocol::OwnerOp::AgentRecover { .. },
            ..
        }
    ) {
        Duration::from_secs(185)
    } else {
        Duration::from_secs(15)
    };
    let operation = async {
        // Status is a liveness probe used by service management and must report
        // a stopped daemon immediately. Ordinary calls bridge a brief restart.
        let probe = matches!(
            &request,
            Request::Owner {
                action: gent_protocol::OwnerOp::Status,
                ..
            }
        );
        let mut socket = connection::connect(home, !probe).await?;
        let mut data = serde_json::to_vec(&request)?;
        data.push(b'\n');
        ensure!(data.len() <= MAX_FRAME_BYTES, "request too large");
        socket.write_all(&data).await?;
        let mut data = Vec::new();
        BufReader::new(socket.take(MAX_FRAME_BYTES as u64 + 1))
            .read_until(b'\n', &mut data)
            .await?;
        ensure!(
            data.len() <= MAX_FRAME_BYTES && data.last() == Some(&b'\n'),
            "invalid daemon response"
        );
        match serde_json::from_slice(&data)? {
            Response::Ok(value) => Ok(value),
            Response::Error(message) => Err(anyhow::anyhow!(message)),
        }
    };
    tokio::time::timeout(timeout, operation)
        .await
        .context("daemon request timed out")?
}

pub async fn run(home: &Path) -> Result<()> {
    run_until(home, std::future::pending()).await
}

/// Ownership acquired before update recovery or opening the node database.
pub struct DaemonLock {
    home: std::path::PathBuf,
    _file: fs::File,
    build_info: serde_json::Value,
    changes: store::changes::Changes,
}

impl DaemonLock {
    pub fn acquire(home: &Path) -> Result<Self> {
        recovery::ensure_active(home)?;
        config::private_dir(home)?;
        Ok(Self {
            home: home.to_owned(),
            _file: config::state_lock(home, "daemon.lock")?,
            build_info: serde_json::Value::Null,
            changes: Default::default(),
        })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Content-free hints. Consumers still read their authorized demand page.
    pub fn message_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.changes.mail.subscribe()
    }

    pub fn inbox_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.changes.inbox.subscribe()
    }

    /// Executable metadata reported only by authenticated owner status calls.
    pub fn with_build_info(mut self, build_info: serde_json::Value) -> Self {
        self.build_info = build_info;
        self
    }
}

/// A cooperative update stops accepting new RPCs, drains accepted requests,
/// and waits for in-progress database transactions before releasing ownership.
pub async fn run_until(home: &Path, shutdown: impl std::future::Future<Output = ()>) -> Result<()> {
    run_locked(DaemonLock::acquire(home)?, shutdown).await
}

pub async fn run_locked(
    lock: DaemonLock,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<()> {
    run_locked_until(lock, shutdown::with_signals(shutdown)?).await
}

/// Run until the caller requests shutdown, without installing signal handlers.
/// Supervisors use this to drain dependent services before stopping native RPC.
pub async fn run_locked_until(
    lock: DaemonLock,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<()> {
    run_borrowed_until(&lock, shutdown).await
}

/// The managed service retains its process lock across passive periods.
pub async fn run_borrowed_until(
    lock: &DaemonLock,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<()> {
    tokio::pin!(shutdown);
    let home = lock.home();
    ensure!(machine::paused(home)?.is_none(), "this machine is passive");
    let build_info = Arc::new(lock.build_info.clone());
    let store = store::Store::open(home)?;
    store.watch_changes(&lock.changes);

    let socket = home.join("daemon.sock");
    if socket.exists() {
        fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    store.arm_start_wakes()?;
    let health = store.sync_health.clone();
    let tunnel_slots = store.tunnel_slots.clone();
    let schedule_wakeup = store.schedule_wakeup.clone();
    let file_checkin_wakeup = store.file_checkin_wakeup.clone();
    let store = Arc::new(Mutex::new(store));
    let permits = Arc::new(Semaphore::new(32));
    let uploads = Arc::new(Semaphore::new(2));
    let refresh_waiters = Arc::new(Semaphore::new(64));
    let mut maintenance = tokio::time::interval(Duration::from_secs(15 * 60));
    maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut maintenance_tasks = tokio::task::JoinSet::new();
    let mut requests = tokio::task::JoinSet::new();
    let mut busy = serde_json::to_vec(&Response::Error(
        "daemon is busy; retry the same request".into(),
    ))?;
    busy.push(b'\n');
    let sync_task = sync::start(store.clone())?;
    let invitation_task = invitation_transport::owner::start(store.clone());
    let scheduler = tokio::spawn(run_scheduler(
        store.clone(),
        schedule_wakeup,
        "wake scheduler",
        store::wake_jobs::poll,
    ));
    let file_checkins = tokio::spawn(run_scheduler(
        store.clone(),
        file_checkin_wakeup,
        "transfer check-ins",
        store::file_checkin_worker::poll,
    ));
    eprintln!("Gent daemon listening at {}", socket.display());
    loop {
        tokio::select! {
            _=&mut shutdown=>break,
            _=health.machine_conflict.notified()=>break,
            _=maintenance.tick(), if maintenance_tasks.is_empty()=> {
                let store = store.clone();
                maintenance_tasks.spawn(access::run(store, "maintenance", |store| store.maintain()));
            }
            result=maintenance_tasks.join_next(), if !maintenance_tasks.is_empty()=> {
                if let Some(result) = result
                    && let Err(error) = result? {
                    eprintln!("Gent configuration maintenance pending: {error}");
                }
            }
            _=requests.join_next(), if !requests.is_empty()=> {}
            connection=listener.accept()=> {
                let (stream,_)=connection?;
                let Ok(permit)=permits.clone().try_acquire_owned() else {
                    let _ = stream.try_write(&busy);
                    continue;
                };
                let store=store.clone();
                let uploads=uploads.clone();
                let refresh_waiters=refresh_waiters.clone();
                let build_info=build_info.clone();
                requests.spawn(async move {
                    let _=serve(stream,store,uploads,permit,build_info,refresh_waiters).await;
                });
            }
        }
    }
    tunnel_slots.close();
    scheduler.abort();
    file_checkins.abort();
    let _ = scheduler.await;
    let _ = file_checkins.await;
    drop(listener);
    fs::remove_file(&socket)?;
    if let Some(task) = sync_task {
        task.abort();
        let _ = task.await;
    }
    invitation_task.stop().await;
    // Request handlers already enforce their own deadlines. Dropping them here
    // could lose the response after a committed send; let accepted RPCs finish.
    while requests.join_next().await.is_some() {}
    while maintenance_tasks.join_next().await.is_some() {}
    access::run(store, "shutdown", |_| Ok(())).await?;
    Ok(())
}

async fn run_scheduler<F: std::future::Future<Output = Result<Option<Duration>>>>(
    store: Arc<Mutex<store::Store>>,
    changed: Arc<tokio::sync::Notify>,
    name: &'static str,
    poll: fn(Arc<Mutex<store::Store>>) -> F,
) {
    loop {
        let delay = match poll(store.clone()).await {
            Ok(delay) => delay,
            Err(error) => {
                eprintln!("Gent {name}: {error}");
                Some(Duration::from_secs(60))
            }
        };
        match delay {
            None => changed.notified().await,
            Some(delay) if delay.is_zero() => tokio::task::yield_now().await,
            Some(delay) => tokio::select! {
                _ = changed.notified() => {},
                _ = tokio::time::sleep(delay) => {},
            },
        }
    }
}

async fn serve(
    stream: UnixStream,
    store: Arc<Mutex<store::Store>>,
    uploads: Arc<Semaphore>,
    permit: OwnedSemaphorePermit,
    build_info: Arc<serde_json::Value>,
    refresh_waiters: Arc<Semaphore>,
) -> Result<()> {
    let started = tokio::time::Instant::now();
    let mut stream = BufReader::new(stream);
    let mut frame = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        (&mut stream)
            .take(MAX_FRAME_BYTES as u64 + 1)
            .read_until(b'\n', &mut frame),
    )
    .await
    .context("request frame timed out")??;
    ensure!(
        frame.len() <= MAX_FRAME_BYTES && frame.last() == Some(&b'\n'),
        "invalid request frame"
    );
    if let Some(bytes) = frame.strip_prefix(tunnel::PREFIX) {
        return sync::direct::tunnel::local_rpc(stream, store, bytes).await;
    }
    let decoded = serde_json::from_slice::<Request>(&frame);
    let report_build = matches!(
        &decoded,
        Ok(Request::Owner {
            action: gent_protocol::OwnerOp::Status,
            ..
        })
    );
    let deadline = started
        + if matches!(
            &decoded,
            Ok(Request::Owner {
                action: gent_protocol::OwnerOp::HistoryImport { .. }
                    | gent_protocol::OwnerOp::AgentRecover { .. },
                ..
            })
        ) {
            Duration::from_secs(180)
        } else {
            Duration::from_secs(10)
        };
    let admitted = match decoded {
        Ok(request) => {
            match tokio::time::timeout_at(deadline, rpc_admission::check(store.clone(), &request))
                .await
            {
                Ok(Ok(())) => Ok(request),
                Ok(Err(error)) => Err(Response::Error(error.to_string())),
                Err(_) => Err(Response::Error("cluster data admission timed out".into())),
            }
        }
        Err(_) => Err(Response::Error("invalid request".into())),
    };
    let mut response = match admitted {
        Ok(
            request @ (Request::Agent {
                action: gent_protocol::AgentOp::Identity,
                ..
            }
            | Request::HostedAgent {
                action: gent_protocol::AgentOp::Identity,
                ..
            }),
        ) => {
            match tokio::time::timeout_at(
                deadline,
                rpc_admission::identity(store, request, deadline),
            )
            .await
            {
                Ok(Ok(response)) => response,
                Ok(Err(error)) => Response::Error(error.to_string()),
                Err(_) => Response::Error("identity lookup timed out".into()),
            }
        }
        Ok(Request::Owner {
            credential,
            action: gent_protocol::OwnerOp::NodeSuspensionStatus,
        }) => {
            let read = configuration_log::service_own_status(store, credential);
            match tokio::time::timeout_at(deadline, read).await {
                Ok(Ok(value)) => Response::Ok(value),
                Ok(Err(error)) => Response::Error(error.to_string()),
                Err(_) => Response::Error("relay suspension status timed out".into()),
            }
        }
        Ok(Request::Owner {
            credential,
            action:
                action @ (gent_protocol::OwnerOp::WakeTriggers { .. }
                | gent_protocol::OwnerOp::SetWakeTrigger { .. }
                | gent_protocol::OwnerOp::RemoveWakeTrigger { .. }),
        }) => {
            let call = sync::direct::wake_triggers::route(store, credential, action);
            match tokio::time::timeout_at(deadline, call).await {
                Ok(Ok(value)) => Response::Ok(value),
                Ok(Err(error)) => Response::Error(error.to_string()),
                Err(_) => {
                    Response::Error("trigger request timed out; refresh the trigger list".into())
                }
            }
        }
        Ok(
            request @ (Request::Owner {
                action: gent_protocol::OwnerOp::DashboardGrant { .. },
                ..
            }
            | Request::DashboardDelegate { .. }),
        ) => {
            match tokio::time::timeout_at(
                deadline,
                sync::direct::board_grant::route(store, request),
            )
            .await
            {
                Ok(Ok(value)) => Response::Ok(value),
                Ok(Err(error)) => Response::Error(error.to_string()),
                Err(_) => Response::Error(
                    "board grant operation timed out; check the current revision".into(),
                ),
            }
        }
        Ok(Request::Owner {
            credential,
            action: gent_protocol::OwnerOp::DashboardRemoteHtml { boards },
        }) => {
            let read = sync::direct::board_html::read(store, credential, boards);
            match tokio::time::timeout_at(deadline, read).await {
                Ok(Ok(rows)) => Response::Ok(serde_json::json!(rows)),
                Ok(Err(error)) => Response::Error(error.to_string()),
                Err(_) => Response::Error("board carrier timed out".into()),
            }
        }
        Ok(Request::Owner {
            credential,
            action: gent_protocol::OwnerOp::RefreshStats,
        }) => {
            // Move long-lived waiters out of the ordinary request pool as soon
            // as the frame is classified. Bound their sockets independently.
            drop(permit);
            match refresh_waiters.try_acquire_owned() {
                Ok(_slot) => {
                    let refresh = async {
                        let wait =
                            access::run(store.clone(), "start statistics refresh", move |s| {
                                s.begin_stats_refresh(&credential)
                            })
                            .await?;
                        let id = wait.wait(deadline - Duration::from_secs(1)).await;
                        access::run(store, "read refreshed statistics", move |s| {
                            s.stats_snapshot(Some(id))
                        })
                        .await
                    };
                    match tokio::time::timeout_at(deadline, refresh).await {
                        Ok(Ok(value)) => Response::Ok(value),
                        Ok(Err(error)) => Response::Error(error.to_string()),
                        Err(_) => Response::Error(
                            "statistics request timed out waiting for local storage".into(),
                        ),
                    }
                }
                Err(_) => {
                    Response::Error("too many statistics refresh waiters; retry shortly".into())
                }
            }
        }
        Ok(request) => {
            if matches!(
                &request,
                Request::Agent {
                    action: gent_protocol::AgentOp::FileReceive { .. },
                    ..
                } | Request::HostedAgent {
                    action: gent_protocol::AgentOp::FileReceive { .. },
                    ..
                }
            ) {
                return tokio::time::timeout_at(
                    deadline,
                    receive::serve(stream, store, uploads, request),
                )
                .await
                .context("file receive timed out")?;
            }
            match tokio::time::timeout_at(
                deadline,
                access::run(store, "local request", move |store| {
                    // Keep capacity reserved until the transaction or cancelled
                    // queue entry exits, even after its socket times out.
                    let _permit = permit;
                    Ok(store.handle(request))
                }),
            )
            .await {
                Ok(result) => result?,
                Err(_) => Response::Error("daemon operation timed out; local storage is busy or the operation is still finishing; retry with the same request ID".into()),
            }
        }
        Err(error) => error,
    };
    if report_build
        && !build_info.is_null()
        && let Response::Ok(value) = &mut response
    {
        value["build"] = (*build_info).clone();
    }
    let mut response = serde_json::to_vec(&response)?;
    response.push(b'\n');
    ensure!(response.len() <= MAX_FRAME_BYTES, "response too large");
    // A timed-out transaction still deserves a complete protocol error frame.
    tokio::time::timeout(
        Duration::from_secs(2),
        stream.get_mut().write_all(&response),
    )
    .await
    .context("response write timed out")??;
    Ok(())
}

#[cfg(test)]
mod tests;
