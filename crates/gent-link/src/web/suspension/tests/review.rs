use super::*;
use gent_protocol::{Request, Response};
use std::cell::{Cell, RefCell};
use std::os::unix::fs::PermissionsExt;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

struct Fixture {
    home: tempfile::TempDir,
    cfg: config::Config,
    carrier: String,
    routes: RefCell<BTreeMap<String, String>>,
    revision: Cell<u64>,
    checks: Cell<usize>,
    blocker: Cell<Option<&'static str>>,
    inspected: RefCell<BTreeSet<String>>,
    prepared: RefCell<BTreeSet<String>>,
}

impl Fixture {
    fn new() -> Result<Self> {
        let home = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let cfg = config::initialize(home.path(), "other carrier")?;
        Ok(Self {
            home,
            cfg,
            carrier: Uuid::new_v4().to_string(),
            routes: RefCell::default(),
            revision: Cell::new(1),
            checks: Cell::default(),
            blocker: Cell::default(),
            inspected: RefCell::default(),
            prepared: RefCell::default(),
        })
    }

    fn route(&self, id: &str, host: &str) {
        let old = self.routes.borrow_mut().insert(id.into(), host.into());
        if old.as_deref() != Some(host) {
            self.revision.set(self.revision.get() + 1);
        }
    }

    async fn daemon(&self, listener: UnixListener) -> Result<()> {
        loop {
            let (stream, _) = listener.accept().await?;
            let mut socket = BufReader::new(stream);
            let mut line = String::new();
            socket.read_line(&mut line).await?;
            let Request::Owner { action, .. } = serde_json::from_str(&line)? else {
                panic!("expected owner RPC")
            };
            let rev = self.revision.get();
            let response = match action {
                OwnerOp::Status => {
                    Response::Ok(json!({"cluster": self.cfg.cluster, "node": self.cfg.node,
                    "can_set_release_channel":true,"messaging_enabled":true,"authority":{"fresh":true,"mode":"peers","revision":rev}}))
                }
                OwnerOp::Nodes => {
                    let mut target = member(&self.carrier, None, 1, rev);
                    target["name"] = "selected carrier".into();
                    let mut other = member(&self.cfg.node.id, None, 2, rev);
                    other["name"] = "other carrier".into();
                    let mut rows = vec![target, other];
                    for (id, host) in self.routes.borrow().iter() {
                        rows.push(member(id, Some(host), 3, rev));
                    }
                    Response::Ok(json!(rows))
                }
                OwnerOp::CheckWebSuspensionSupport { node_id } => {
                    assert_eq!(node_id, self.carrier);
                    self.checks.set(self.checks.get() + 1);
                    match self.blocker.get() {
                        Some(message) => Response::Error(message.into()),
                        None => Response::Ok(json!({})),
                    }
                }
                OwnerOp::Agents => Response::Ok(json!([])),
                _ => panic!("unexpected owner RPC"),
            };
            let mut bytes = serde_json::to_vec(&response)?;
            bytes.push(b'\n');
            socket.get_mut().write_all(&bytes).await?;
        }
    }

    async fn run(
        &self,
        expected: Option<&Plan>,
        answer: impl Fn(&str, Option<Uuid>) -> Result<Option<Handoff>>,
    ) -> Result<Plan> {
        let request_id = Uuid::new_v4().to_string();
        let (id, mode) = match expected {
            Some(plan) => (&plan.request_id, ReviewMode::Revalidate(plan)),
            None => (&request_id, ReviewMode::Prepare(None)),
        };
        self.inspected.borrow_mut().clear();
        self.prepared.borrow_mut().clear();
        review(
            self.home.path(),
            &self.carrier,
            id,
            mode,
            Duration::from_secs(4),
            &Progress::default(),
            async |_: &Path, carrier: &str, id: String, request: Option<Uuid>| {
                assert_eq!(carrier, self.carrier);
                if request.is_some() {
                    self.prepared.borrow_mut().insert(id.clone());
                } else {
                    self.inspected.borrow_mut().insert(id.clone());
                }
                let response = answer(&id, request);
                Reply {
                    id,
                    request,
                    response,
                }
            },
        )
        .await
    }
}

#[tokio::test]
async fn mixed_hosts_inspect_tracked_remotes_and_keep_only_scoped_handoffs() -> Result<()> {
    let f = Fixture::new()?;
    let listener = UnixListener::bind(f.home.path().join("daemon.sock"))?;
    let [local, missing, failed, incomplete, moving] =
        std::array::from_fn(|_| Uuid::new_v4().to_string());
    let check = async {
        for id in [&local, &missing, &failed, &incomplete, &moving] {
            f.route(id, &f.carrier);
        }
        let first = f
            .run(None, |_, req| {
                assert!(req.is_some());
                Ok(Some(unavailable("no_standby")))
            })
            .await?;
        assert_eq!(first.recovery.len(), 5);
        for id in [&missing, &failed, &incomplete] {
            f.route(id, &f.cfg.node.id);
        }
        let answer = |id: &str, req: Option<Uuid>| {
            if let Some(request) = req {
                if id == moving {
                    f.route(id, &f.cfg.node.id);
                    return Ok(Some(Handoff::Ready {
                        host: f.cfg.node.id.clone(),
                        epoch: 2,
                        generation: 3,
                        expires_at: request.get_timestamp().unwrap().to_unix().0 + 300,
                    }));
                }
                return Ok(Some(unavailable(if id == incomplete {
                    "replacement_unavailable"
                } else {
                    "no_standby"
                })));
            }
            if id == failed {
                anyhow::bail!("inspection unavailable");
            }
            Ok((id == incomplete).then(|| unavailable("expired")))
        };
        let plan = f.run(None, answer).await?;
        assert_eq!(
            *f.inspected.borrow(),
            BTreeSet::from([missing.clone(), failed.clone(), incomplete.clone()])
        );
        assert_eq!(
            *f.prepared.borrow(),
            BTreeSet::from([local.clone(), incomplete.clone(), moving.clone()])
        );
        assert_eq!(
            plan.unverified.iter().map(|u| &u.id).collect::<Vec<_>>(),
            [&failed]
        );
        assert_eq!(plan.guard_moves()?[0].web_node, moving);
        assert_eq!(plan.guard_recovery()?.len(), 2);
        assert_eq!(plan.carrier_name, "selected carrier");
        for (id, host, label) in [
            (&local, &f.carrier, "selected carrier"),
            (&incomplete, &f.cfg.node.id, "other carrier"),
        ] {
            let row = plan.recovery.iter().find(|r| &r.id == id).unwrap();
            assert_eq!(row.carrier.as_ref(), Some(host));
            assert_eq!(row.carrier_name.as_deref(), Some(label));
            assert_eq!(plan.attempts[id], first.attempts[id]);
        }
        // Another fresh command gets an authoritative null for the now-remote
        // successful move. The original review can still revalidate that exact attempt.
        let separate = f.run(None, answer).await?;
        assert!(!separate.attempts.contains_key(&moving));
        assert!(plan.same_review(&f.run(Some(&plan), answer).await?));
        Ok(())
    };
    tokio::select! { r = check => r, r = f.daemon(listener) => r }
}

#[tokio::test]
async fn authorization_precedes_prepare_even_when_a_child_attaches_during_inspection() -> Result<()>
{
    let f = Fixture::new()?;
    let listener = UnixListener::bind(f.home.path().join("daemon.sock"))?;
    let web = Uuid::new_v4().to_string();
    let check = async {
        f.route(&web, &f.cfg.node.id);
        f.blocker.set(Some(
            "web suspension review requires an active native administrator",
        ));
        let empty = f
            .run(None, |_, req| {
                assert!(req.is_none());
                Ok(None)
            })
            .await?;
        assert!(empty.attempts.is_empty());
        assert_eq!(f.checks.get(), 0);
        let err = f
            .run(None, |id, req| {
                assert!(req.is_none());
                f.route(id, &f.carrier);
                Ok(None)
            })
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Suspension was not submitted. web suspension review requires an active native administrator"
        );
        assert_eq!(f.checks.get(), 1);
        assert!(f.prepared.borrow().is_empty());
        f.blocker.set(Some("invalid request"));
        let err = f
            .run(None, |_, _| panic!("blocked before bridge control"))
            .await
            .unwrap_err();
        assert!(err.to_string().starts_with("Suspension was not submitted."));
        assert!(err.to_string().contains("update the local Gent daemon"));
        Ok(())
    };
    tokio::select! { r = check => r, r = f.daemon(listener) => r }
}

#[tokio::test]
async fn an_independent_route_change_during_discovery_is_not_a_move_by_this_review() -> Result<()> {
    let f = Fixture::new()?;
    let listener = UnixListener::bind(f.home.path().join("daemon.sock"))?;
    let other = Uuid::new_v4().to_string();
    let web = Uuid::new_v4().to_string();
    let check = async {
        f.route(&other, &f.cfg.node.id);
        f.route(&web, &f.carrier);
        let plan = f
            .run(None, |id, req| {
                assert!(req.is_none());
                assert_eq!(id, other);
                f.route(&web, &f.cfg.node.id);
                Ok(None)
            })
            .await?;
        assert!(plan.attempts.is_empty() && plan.guard_recovery()?.is_empty());
        assert_eq!(plan.unverified[0].id, web);
        assert_eq!(f.checks.get(), 0);
        let fresh = f
            .run(Some(&plan), |_, req| {
                assert!(req.is_none());
                Ok(None)
            })
            .await?;
        assert!(fresh.unverified.is_empty());
        Ok(())
    };
    tokio::select! { r = check => r, r = f.daemon(listener) => r }
}

#[tokio::test]
async fn newly_associated_attempt_invalidates_approval_without_prepare_or_cache_write() -> Result<()>
{
    let f = Fixture::new()?;
    let listener = UnixListener::bind(f.home.path().join("daemon.sock"))?;
    let web = Uuid::new_v4().to_string();
    f.route(&web, &f.cfg.node.id);
    let check = async {
        let first = f
            .run(None, |_, req| {
                assert!(req.is_none());
                Ok(None)
            })
            .await?;
        assert!(first.attempts.is_empty());
        let error = f
            .run(Some(&first), |_, req| {
                assert!(req.is_none(), "stale approval must stop before Prepare");
                Ok(Some(unavailable("expired")))
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("review changed")
                && error.contains(&web)
                && error.contains("other carrier")
        );
        assert_eq!(f.checks.get(), 0);
        let cache = f
            .home
            .path()
            .join("web-suspension")
            .join(format!("{}-{}.json", f.cfg.cluster.id, f.carrier));
        assert!(
            !cache.exists(),
            "the rejected approval persisted a new attempt"
        );
        Ok(())
    };
    tokio::select! { r = check => r, r = f.daemon(listener) => r }
}
