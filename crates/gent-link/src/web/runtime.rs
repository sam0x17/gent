use super::*;
use std::collections::BTreeMap;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

// Errors can contain the complete connector URL, owner paths or HTTP bodies.
// Keep only fixed categories, including for repeated record scan failures.
fn interruption(error: &anyhow::Error) -> &'static str {
    use super::failover::client::TransportUnavailable;
    if let Some(transport) = error.downcast_ref::<TransportUnavailable>() {
        return match transport {
            TransportUnavailable::Send => "control_send",
            TransportUnavailable::Read => "control_read",
        };
    }
    if error.is::<gent_daemon::hosted::PendingFileUpload>() {
        return "upload_pending";
    }
    if error.is::<tokio::time::error::Elapsed>() {
        return "timeout";
    }
    if error.is::<tokio_tungstenite::tungstenite::Error>() {
        return "websocket";
    }
    if error.is::<serde_json::Error>() {
        return "invalid_json";
    }
    if error.is::<std::io::Error>() {
        return "io";
    }
    let message = error
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| error.downcast_ref::<String>().map(String::as_str))
        .unwrap_or_default();
    match message {
        "web carrier admission unavailable" | "invalid web carrier admission" => "admission",
        "web standby disconnected"
        | "unexpected web standby response"
        | "web standby backend changed" => "standby",
        "web carrier grant lost" => "grant_lost",
        "web carrier grant expired" | "local web grant expired" | "web work grant expired" => {
            "grant_expired"
        }
        "web carrier lease changed"
        | "web carrier grant changed"
        | "web carrier epoch changed or closed" => "carrier_changed",
        "web hosting route changed; reacquiring carrier lease"
        | "web route takeover rejected"
        | "web route synchronization pending" => "route",
        "web checkpoint capacity reached" => "checkpoint_full",
        "web checkpoint digest mismatch"
        | "invalid web checkpoint"
        | "web checkpoint identity changed" => "checkpoint_invalid",
        "web carrier release failed" => "release",
        "hosting configuration was rejected"
        | "hosting activation is pending; retrying the saved request" => "activation",
        _ => "other",
    }
}

#[derive(Default)]
struct Notices(BTreeMap<(&'static str, &'static str), tokio::time::Instant>);

impl Notices {
    fn admit(
        &mut self,
        stage: &'static str,
        cause: &'static str,
        now: tokio::time::Instant,
    ) -> bool {
        let key = (stage, cause);
        if self
            .0
            .get(&key)
            .is_some_and(|last| now.duration_since(*last) < Duration::from_secs(60))
        {
            return false;
        }
        self.0.insert(key, now);
        true
    }

    fn report(&mut self, stage: &'static str, cause: &'static str) {
        if self.admit(stage, cause, tokio::time::Instant::now()) {
            eprintln!("Gent web node interrupted stage={stage} cause={cause}");
        }
    }
}

pub(super) async fn ready(home: &Path) -> bool {
    tokio::time::timeout(Duration::from_secs(2), async {
        let gateway = gateway::control::probe(home).await?;
        let daemon = owner(home, OwnerOp::Status).await?;
        Ok::<_, anyhow::Error>(gateway["connected"] == true && daemon["hosted_by"].is_string())
    })
    .await
    .is_ok_and(|r| r.unwrap_or(false))
}

async fn run(
    parent: &Path,
    home: &Path,
    stop: CancellationToken,
    budget: gent_daemon::hosted::ConnectionBudget,
) -> Result<()> {
    let child = node_home::inspect(home)?;
    let host = node_home::inspect(parent)?;
    if host.service.is_some() && child.hosted_parent()?.is_some() {
        let nodes = owner(parent, OwnerOp::Nodes).await?;
        let create = nodes.as_array().is_some_and(|nodes| {
            nodes
                .iter()
                .any(|n| n["id"] == child.node.id && n["hosted_by"] == host.node.id)
        });
        return Box::pin(super::failover::run(
            parent,
            home,
            &child.node.id,
            create,
            stop,
            budget,
        ))
        .await;
    }
    owner(
        parent,
        OwnerOp::PrepareHostedNode {
            node_id: child.node.id.clone(),
            home: home.into(),
        },
    )
    .await?;
    let id = gent_crypto::scoped_id(
        b"gent/hosted-node-activation/v1\0",
        &[host.node.id.as_bytes(), child.node.id.as_bytes()],
    )
    .to_string();
    let result = owner(
        parent,
        OwnerOp::Configure {
            request_id: id.clone(),
            edit: gent_protocol::ConfigurationEdit::HostNode {
                node_id: child.node.id.clone(),
                parent: host.node.id,
            },
        },
    )
    .await?;
    ensure!(
        result["state"] != "rejected",
        "hosting configuration was rejected"
    );
    let key = config::read_private(&home.join("owner.key"))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    loop {
        if gent_daemon::request(
            parent,
            gent_protocol::Request::HostedStatus {
                node_id: child.node.id.clone(),
                gateway_credential: key.clone(),
            },
        )
        .await
        .is_ok()
        {
            break;
        }
        let status = owner(
            parent,
            OwnerOp::ConfigurationRequests {
                request_id: Some(id.clone()),
            },
        )
        .await?;
        ensure!(
            status["state"] != "rejected",
            "hosting configuration was rejected"
        );
        tokio::select! {
            _=stop.cancelled()=>return Ok(()),
            _=tokio::time::sleep_until(deadline)=>anyhow::bail!("hosting activation is pending; retrying the saved request"),
            _=tokio::time::sleep(Duration::from_secs(1))=>{},
        }
    }
    let daemon_stop = CancellationToken::new();
    let gateway_stop = CancellationToken::new();
    if host.service.is_some() {
        return Box::pin(super::failover::run(
            parent,
            home,
            &child.node.id,
            true,
            stop,
            budget,
        ))
        .await;
    }
    crate::lifecycle::run(
        Box::pin(gent_daemon::hosted::run_with_budget(
            home,
            daemon_stop.clone().cancelled_owned(),
            budget,
        )),
        Box::pin(gateway::run_web(
            home.to_owned(),
            gateway_stop.clone(),
            None,
        )),
        std::future::pending(),
        stop.cancelled(),
        daemon_stop,
        gateway_stop,
    )
    .await
}

/// The parent alone renews the account session, extending all child transport
/// leases. Children have no GitHub credentials, updater, or host integrations.
pub(crate) async fn maintain(parent: &Path, stop: CancellationToken) {
    let budget = gent_daemon::hosted::ConnectionBudget::default();
    let mut tasks = JoinSet::new();
    let mut active = BTreeMap::<PathBuf, CancellationToken>::new();
    let mut retry = BTreeMap::new();
    let mut interval = tokio::time::interval(Duration::from_secs(3));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut notices = Notices::default();
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                if let Ok((home, cause)) = result {
                    if let Some(cause) = cause {
                        notices.report("runtime", cause);
                    }
                    active.remove(&home);
                    retry.insert(home, tokio::time::Instant::now() + Duration::from_secs(15));
                } else {
                    // An unexpected panic must not strand a permanent active
                    // entry. Restart the supervisor with all children drained.
                    notices.report("supervisor", "task_failed");
                    break;
                }
            },
            _ = interval.tick() => {
                match storage::list(parent) {
                    Ok(records) => {
                        let revoked:std::collections::BTreeSet<_>=records.iter().filter(|(_,r)|r.revoked)
                            .filter_map(|(_,r)|r.node.clone()).collect();
                        let known:std::collections::BTreeSet<_>=records.iter().filter_map(|(_,r)|r.node.clone()).collect();
                        let mut desired: BTreeMap<PathBuf,Option<String>> = records.into_iter()
                            .filter(|(_, r)| r.node.is_some() && !r.revoked)
                            .map(|(home, _)| (home,None)).collect();
                        if let Ok(cfg)=node_home::inspect(parent)
                            && cfg.service.is_some()
                            && let Ok(nodes)=owner(parent,OwnerOp::Nodes).await
                            && let Some(nodes)=nodes.as_array()
                            && nodes.iter().any(|n|n["id"]==cfg.node.id && n["can_configure"]==true) {
                            for node in nodes.iter().filter(|n|n["hosted_by"].is_string()) {
                                let Some(id)=node["id"].as_str() else {continue;};
                                if revoked.contains(id) || known.contains(id) {continue;}
                                if desired.len()>=storage::MAX_NODES {break;}
                                let home=storage::portable_home(parent,id);
                                desired.entry(home).or_insert_with(||Some(id.into()));
                            }
                        }
                        for (home, token) in &active {
                            if !desired.contains_key(home) { token.cancel(); }
                        }
                        for (home,discovered) in desired {
                            if active.contains_key(&home) || retry.get(&home)
                                .is_some_and(|when| *when > tokio::time::Instant::now()) { continue; }
                            let token = stop.child_token();
                            active.insert(home.clone(), token.clone());
                            let parent=parent.to_owned();
                            let budget=budget.clone();
                            tasks.spawn(async move {
                                let result=if let Some(node)=discovered {
                                    Box::pin(super::failover::run(&parent,&home,&node,false,token,budget)).await
                                } else {Box::pin(run(&parent,&home,token,budget)).await};
                                (home, result.as_ref().err().map(interruption))
                            });
                        }
                    },
                    Err(error) => notices.report("records", interruption(&error)),
                }
            },
        }
    }
    for token in active.values() {
        token.cancel();
    }
    while tasks.join_next().await.is_some() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_interruptions_never_include_record_or_transport_details() {
        use super::super::failover::client::TransportUnavailable;
        let secret = "https://fixture.invalid/secret?chat=private\nBearer fixture-secret";
        for (error, expected) in [
            (
                anyhow::Error::new(TransportUnavailable::Send).context(secret),
                "control_send",
            ),
            (
                anyhow::Error::new(TransportUnavailable::Read).context(secret),
                "control_read",
            ),
            (
                anyhow::Error::new(std::io::Error::other("/private/fixture")),
                "io",
            ),
            (anyhow::anyhow!("web carrier grant lost"), "grant_lost"),
            (
                anyhow::anyhow!(gent_daemon::hosted::PendingFileUpload),
                "upload_pending",
            ),
            (anyhow::anyhow!("web carrier grant lost {secret}"), "other"),
            (anyhow::Error::msg(secret), "other"),
        ] {
            assert_eq!(interruption(&error), expected);
        }
    }

    #[test]
    fn changing_raw_errors_cannot_bypass_web_notice_limit() {
        let mut notices = Notices::default();
        let now = tokio::time::Instant::now();
        assert!(notices.admit("records", "other", now));
        for i in 0..100 {
            let error = anyhow::anyhow!("private record {i}");
            assert!(!notices.admit(
                "records",
                interruption(&error),
                now + Duration::from_secs(59)
            ));
        }
        assert_eq!(notices.0.len(), 1);
        assert!(notices.admit("runtime", "grant_lost", now));
        assert!(notices.admit("records", "other", now + Duration::from_secs(60)));
    }

    #[test]
    fn web_supervisor_futures_fit_on_the_default_worker_stack() {
        let path = Path::new("unused");
        let stop = CancellationToken::new();
        let budget = gent_daemon::hosted::ConnectionBudget::default();
        let futures = [
            (
                "supervisor",
                std::mem::size_of_val(&maintain(path, stop.clone())),
            ),
            (
                "named web runtime",
                std::mem::size_of_val(&run(path, path, stop.clone(), budget.clone())),
            ),
            (
                "failover",
                std::mem::size_of_val(&super::super::failover::run(
                    path, path, "web", false, stop, budget,
                )),
            ),
        ];
        // Crossing this threshold previously embedded ~250 KiB in each task,
        // copied at several await boundaries before the first control request.
        for (name, bytes) in futures {
            eprintln!("{name} future: {bytes} bytes");
            assert!(bytes <= 16 * 1024, "{name} future is {bytes} bytes");
        }
    }
}
