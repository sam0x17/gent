//! Exercise the grant ALPN between two enrolled, loopback-only daemons.
use super::*;
use crate::sync::direct::board_grant::{self, Call};
use gent_protocol::dashboard::{GrantAdmin, GrantOp, MAX_HTML_BYTES};
use tokio::{net::UnixListener, sync::Semaphore};

async fn socket_call(home: &Path, store: Arc<Mutex<Store>>, request: Request) -> Result<Value> {
    let listener = UnixListener::bind(home.join("daemon.sock"))?;
    let serve = async {
        let (stream, _) = listener.accept().await?;
        let slots = Arc::new(Semaphore::new(1));
        let permit = slots.clone().acquire_owned().await?;
        crate::serve(
            stream,
            store,
            slots.clone(),
            permit,
            Arc::new(Value::Null),
            slots,
        )
        .await
    };
    let (served, reply) = tokio::join!(serve, crate::request(home, request));
    std::fs::remove_file(home.join("daemon.sock"))?;
    served?;
    reply
}

async fn connect(stores: &[Arc<Mutex<Store>>; 2]) -> Result<[Arc<Direct>; 2]> {
    let health = stores
        .each_ref()
        .map(|s| s.lock().unwrap().sync_health.clone());
    let a = Direct::start(stores[0].clone(), health[0].clone())
        .await?
        .unwrap();
    let b = Direct::start(stores[1].clone(), health[1].clone())
        .await?
        .unwrap();
    a.advertise(stores[0].clone()).await?;
    b.advertise(stores[1].clone()).await?;
    pump(stores);
    Ok([a, b])
}

#[tokio::test]
async fn remote_board_grant_enforces_authority_and_retry_boundaries() -> Result<()> {
    let mut pair = Pair::new().await;
    for i in 0..2 {
        pair.agent(
            i,
            AgentOp::DashboardPublish {
                expected_revision: 0,
                title: "Trial".into(),
                file_id: None,
                actions: None,
                html: Some("<main>First</main>".into()),
            },
        )?;
    }
    super::super::directory_push_tests::negotiate(&mut pair);
    let who = Uuid::parse_str(&pair.agents[1])?;
    let other = Uuid::parse_str(&pair.agents[0])?;
    let owner = config::read_private(&pair.homes[0].path().join("owner.key"))?;
    let member = config::read_private(&pair.homes[1].path().join("owner.key"))?;
    let secret = "8".repeat(64);
    let issue = GrantAdmin::Issue {
        verifier: crate::store::grant_verifier(&pair.stores[0].config.cluster.id, who, &secret)?,
        expected_revision: 1,
    };
    let carrier_id = pair.stores[1].local_node_id().to_owned();
    // Make the membership distinction explicit even if enrollment defaults change.
    pair.owner(
        0,
        OwnerOp::DelegateConfiguration {
            node_id: carrier_id,
            allow: false,
        },
    )?;
    pair.pump();
    let stores = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let admin = |from: usize, credential: &str, agent, action| {
        board_grant::route(
            stores[from].clone(),
            Request::Owner {
                credential: credential.to_owned(),
                action: OwnerOp::DashboardGrant { agent, action },
            },
        )
    };
    let delegate = |from: usize, agent, key: &str, action| {
        board_grant::route(
            stores[from].clone(),
            Request::DashboardDelegate {
                agent,
                secret: key.into(),
                action,
            },
        )
    };

    // Local operations require no QUIC listener. An unprivileged node cannot
    // issue a grant, even with its own valid local owner key.
    assert!(admin(1, &member, who, issue.clone()).await.is_err());
    assert!(delegate(1, who, &secret, GrantOp::Get).await.is_err());
    let _transports = connect(&stores).await?;

    assert!(admin(0, "wrong", who, issue.clone()).await.is_err());
    assert!(admin(1, &member, other, issue.clone()).await.is_err());
    let issued = socket_call(
        pair.homes[0].path(),
        stores[0].clone(),
        Request::Owner {
            credential: owner.clone(),
            action: OwnerOp::DashboardGrant {
                agent: who,
                action: issue.clone(),
            },
        },
    )
    .await?;
    assert_eq!(issued["revision"], 2);
    assert_eq!(admin(0, &owner, who, issue.clone()).await?, issued);
    // Fresh peer bindings and a matching target are checked independently at
    // the carrier, including when the caller skips its own admission checks.
    {
        let (mut board, addr) = stores[0]
            .lock()
            .unwrap()
            .board_grant_target(who, Some(&owner))?;
        assert!(addr.is_some());
        let (_, source) = stores[1].lock().unwrap().board_grant_target(other, None)?;
        let requester = source.unwrap().id;
        let carrier = stores[1].lock().unwrap();
        carrier.check_board_grant_peer(requester, &board)?;
        assert!(
            carrier
                .check_board_grant_peer(iroh::SecretKey::generate().public(), &board)
                .is_err()
        );
        board.checkpoint[0] ^= 1;
        assert!(carrier.check_board_grant_peer(requester, &board).is_err());
        board.checkpoint[0] ^= 1;
        board.publisher.push('0');
        assert!(carrier.check_board_grant_peer(requester, &board).is_err());
    }
    {
        let (board, _) = stores[1].lock().unwrap().board_grant_target(other, None)?;
        let (_, addr) = stores[0].lock().unwrap().board_grant_target(who, None)?;
        let mut owner_store = stores[0].lock().unwrap();
        assert!(
            owner_store
                .serve_board_grant(addr.unwrap().id, board, Call::Admin { action: issue })
                .is_err()
        );
    }
    assert_eq!(
        socket_call(
            pair.homes[0].path(),
            stores[0].clone(),
            Request::DashboardDelegate {
                agent: who,
                secret: secret.clone(),
                action: GrantOp::Get
            }
        )
        .await?["title"],
        "Trial"
    );
    assert_eq!(
        delegate(1, who, &secret, GrantOp::Get).await?["revision"],
        2
    );
    assert!(delegate(0, other, &secret, GrantOp::Get).await.is_err());
    assert!(
        delegate(0, who, &"9".repeat(64), GrantOp::Get)
            .await
            .is_err()
    );
    // Every byte requires six JSON bytes; the limit must still admit a full document.
    let html = "\u{1f}".repeat(MAX_HTML_BYTES);
    let update = GrantOp::Update {
        expected_revision: 2,
        html: html.clone(),
    };
    let receipt = delegate(0, who, &secret, update.clone()).await?;
    assert_eq!(receipt["revision"], 3);
    assert_eq!(delegate(0, who, &secret, update).await?, receipt);
    assert_eq!(
        delegate(0, who, &secret, GrantOp::Get).await?["html"]
            .as_str()
            .map(str::len),
        Some(MAX_HTML_BYTES)
    );
    assert!(
        delegate(
            0,
            who,
            &secret,
            GrantOp::Update {
                expected_revision: 2,
                html: "stale".into()
            }
        )
        .await
        .is_err()
    );
    assert!(
        delegate(
            0,
            who,
            &secret,
            GrantOp::Update {
                expected_revision: 3,
                html: "x".repeat(MAX_HTML_BYTES + 1)
            }
        )
        .await
        .is_err()
    );

    for home in &pair.homes {
        let path = home.path().join("test-entitlement");
        let saved = std::fs::read(&path)?;
        std::fs::remove_file(&path)?;
        assert!(delegate(0, who, &secret, GrantOp::Get).await.is_err());
        config::write_private(&path, &saved)?;
    }
    let revoke = GrantAdmin::Revoke {
        expected_revision: 3,
    };
    assert_eq!(admin(0, &owner, who, revoke.clone()).await?["revision"], 4);
    assert_eq!(admin(0, &owner, who, revoke).await?["revision"], 4);
    assert!(delegate(0, who, &secret, GrantOp::Get).await.is_err());
    // Multiple edits coalesce behind an outstanding publication. Its receipt
    // and the next normal presence probe release the latest revision.
    pump(&stores);
    {
        let mut carrier = stores[1].lock().unwrap();
        carrier
            .db
            .execute("UPDATE node_presence SET next_probe_at=0", [])?;
        carrier.presence_tick()?;
    }
    pump(&stores);
    assert_eq!(
        stores[0].lock().unwrap().db.query_row(
            "SELECT revision FROM dashboards WHERE agent=?1",
            [who.to_string()],
            |r| r.get::<_, u64>(0)
        )?,
        4
    );
    Ok(())
}

#[tokio::test]
async fn remote_migration_binds_one_legacy_revision_to_one_grant() -> Result<()> {
    let mut pair = Pair::new().await;
    let board = Uuid::parse_str(&pair.agents[1])?;
    let legacy: gent_protocol::dashboard::Board = serde_json::from_value(json!({
        "title":"Training",
        "widgets":[{"id":"compare","label":"Compare checkpoints","kind":"button","value":"Compare checkpoints"}]
    }))?;
    let second_key = config::secret();
    let call_second = |action| Request::Agent {
        credential: second_key.clone(),
        action,
    };
    let second = pair.stores[1].execute(call_second(AgentOp::Register {
        name: "Other trial".into(),
        provider: "test".into(),
    }))?;
    let other = Uuid::parse_str(second["agent"]["id"].as_str().unwrap())?;
    let define = AgentOp::DashboardDefine {
        expected_revision: 0,
        board: legacy.clone(),
    };
    pair.agent(1, define.clone())?;
    pair.stores[1].execute(call_second(define))?;
    super::super::directory_push_tests::negotiate(&mut pair);

    let cluster = pair.stores[0].config.cluster.id.clone();
    let owner = config::read_private(&pair.homes[0].path().join("owner.key"))?;
    let secret = config::secret();
    let stores = pair.stores.map(|s| Arc::new(Mutex::new(s)));
    let _transports = connect(&stores).await?;

    let migrate = |agent, credential: &str, revision, html: &str| Request::Owner {
        credential: credential.to_owned(),
        action: OwnerOp::DashboardGrant {
            agent,
            action: GrantAdmin::MigrateAndIssue {
                expected_revision: revision,
                verifier: crate::store::grant_verifier(&cluster, agent, &secret).unwrap(),
                html: html.into(),
            },
        },
    };
    let remote = |request| board_grant::route(stores[0].clone(), request);
    let get = |agent, key: &str| Request::DashboardDelegate {
        agent,
        secret: key.to_owned(),
        action: GrantOp::Get,
    };
    assert!(
        remote(migrate(board, "incorrect", 1, "trial"))
            .await
            .is_err()
    );
    assert!(remote(migrate(board, &owner, 1, "")).await.is_err());
    assert!(
        remote(migrate(
            board,
            &owner,
            1,
            &("é".repeat(MAX_HTML_BYTES / 2) + "x")
        ))
        .await
        .is_err()
    );
    assert!(remote(migrate(board, &owner, 2, "stale")).await.is_err());
    assert!(remote(get(board, &secret)).await.is_err());

    // Exercise both the logical byte limit and the sixfold JSON escape bound.
    let html = "\u{1f}".repeat(MAX_HTML_BYTES);
    let issue = || migrate(board, &owner, 1, &html);
    let issued = socket_call(pair.homes[0].path(), stores[0].clone(), issue()).await?;
    assert_eq!(
        issued,
        json!({"agent":board,"revision":2,"sha256":hash(&html)})
    );
    assert_eq!(remote(issue()).await?, issued);
    assert!(
        remote(migrate(board, &owner, 1, "different"))
            .await
            .is_err()
    );
    assert!(
        remote(migrate(board, &owner, 2, "already published"))
            .await
            .is_err()
    );
    assert!(remote(get(board, &config::secret())).await.is_err());
    assert!(remote(get(other, &secret)).await.is_err());
    let published = remote(get(board, &secret)).await?;
    assert_eq!(published["title"], "Training");
    assert!(published["html"].as_str() == Some(html.as_str()));
    let edited = remote(Request::DashboardDelegate {
        agent: board,
        secret: secret.clone(),
        action: GrantOp::Update {
            expected_revision: 2,
            html: "Newer document".into(),
        },
    })
    .await?;
    assert_eq!(edited["revision"], 3);
    assert!(remote(issue()).await.is_err());
    assert_eq!(remote(get(board, &secret)).await?["html"], "Newer document");

    // The publisher and the cluster admin both compare against revision 1.
    // Whichever transaction wins, the other edit cannot change the document or grant.
    let mut changed = legacy;
    changed.title = "Publisher edit".into();
    let native = call_second(AgentOp::DashboardDefine {
        expected_revision: 1,
        board: changed,
    });
    let carrier = stores[1].clone();
    let (edit, migration) = tokio::join!(
        tokio::task::spawn_blocking(move || carrier.lock().unwrap().execute(native)),
        remote(migrate(other, &owner, 1, "Migrated")),
    );
    let edit = edit?;
    assert_ne!(edit.is_ok(), migration.is_ok());
    let board_after = stores[1]
        .lock()
        .unwrap()
        .execute(call_second(AgentOp::DashboardGet))?;
    assert_eq!(board_after["revision"], 2);
    if let Err(conflict) = edit {
        assert!(conflict.to_string().contains("dashboard revision conflict"));
        assert_eq!(remote(get(other, &secret)).await?["html"], "Migrated");
    } else {
        assert!(
            migration
                .unwrap_err()
                .to_string()
                .contains("board grant request rejected")
        );
        assert_eq!(board_after["board"]["title"], "Publisher edit");
        assert!(board_after["board"].get("html").is_none());
        assert!(remote(get(other, &secret)).await.is_err());
    }
    Ok(())
}
