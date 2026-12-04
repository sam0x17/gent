use super::*;

fn member(id: &str, route: Option<&str>, key: u8, revision: u64) -> Value {
    json!({"id":id,"name":"test","hosted_by":route,"signing_key":vec![key; 32],
        "transport_revision":0,"revision":revision,"messaging_enabled":true,"suspended":false})
}

fn directory() -> Result<(Directory, String, String)> {
    let carrier = Uuid::new_v4().to_string();
    let host = Uuid::new_v4().to_string();
    let web = Uuid::new_v4().to_string();
    let scope = Scope {
        cluster: Uuid::new_v4().to_string(),
        operator: host.clone(),
        carrier: carrier.clone(),
        signing_key: [1; 32],
        interval: 0,
    };
    let mut nodes = BTreeMap::new();
    for (id, route, key) in [
        (&carrier, None, 1),
        (&host, None, 2),
        (&web, Some(&carrier), 3),
    ] {
        nodes.insert(
            id.clone(),
            serde_json::from_value(member(id, route.map(String::as_str), key, 10))?,
        );
    }
    Ok((
        Directory {
            scope,
            revision: 10,
            nodes,
        },
        host,
        web,
    ))
}

#[tokio::test]
async fn fresh_reviews_retire_departed_identities_and_confirmation_rejects_the_old_attempt()
-> Result<()> {
    use gent_protocol::{Request, Response};
    use std::cell::Cell;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UnixListener,
    };

    let temp = tempfile::tempdir_in("/tmp")?;
    let home = temp.path().join("node");
    let cfg = config::initialize(&home, "operator")?;
    let carrier = Uuid::new_v4().to_string();
    let web = Uuid::new_v4().to_string();
    let request = Uuid::new_v4().to_string();
    let listener = UnixListener::bind(home.join("daemon.sock"))?;
    let revision = Cell::new(1);
    let daemon = async {
        loop {
            let (stream, _) = listener.accept().await?;
            let mut socket = BufReader::new(stream);
            let mut line = String::new();
            socket.read_line(&mut line).await?;
            let Request::Owner { action, .. } = serde_json::from_str(&line)? else {
                panic!("expected owner RPC");
            };
            let rev = revision.get();
            let value = match action {
                OwnerOp::Status => {
                    json!({"cluster":cfg.cluster,"node":cfg.node,"can_set_release_channel":true,
                    "authority":{"fresh":true,"mode":"peers","revision":rev},"messaging_enabled":true})
                }
                OwnerOp::Nodes => {
                    let mut rows = vec![
                        member(&carrier, None, 1, rev),
                        member(&cfg.node.id, None, 2, rev),
                    ];
                    match rev {
                        1 => rows.push(member(&web, Some(&carrier), 3, rev)),
                        2 => rows.push(member(&web, Some(&carrier), 4, rev)),
                        3 => {} // Removed from signed membership.
                        4 => rows.push(member(&web, Some(&cfg.node.id), 5, rev)),
                        _ => unreachable!(),
                    }
                    json!(rows)
                }
                OwnerOp::Agents => json!([]),
                _ => panic!("unexpected control in a local-only fixture"),
            };
            let mut bytes = serde_json::to_vec(&Response::Ok(value))?;
            bytes.push(b'\n');
            socket.get_mut().write_all(&bytes).await?;
        }
    };
    let check = async {
        let original = prepare(&home, &carrier, &request, None).await?;
        assert_eq!(original.guard_recovery()?[0].web_node, web);
        revision.set(2);
        assert!(
            revalidate(&home, &original)
                .await
                .unwrap_err()
                .to_string()
                .contains("review again")
        );
        let replacement = prepare(&home, &carrier, &request, None).await?;
        assert_ne!(original.attempts[&web], replacement.attempts[&web]);
        assert_eq!(replacement.guard_recovery()?[0].carrier, carrier);
        assert!(replacement.same_review(&revalidate(&home, &replacement).await?));

        revision.set(3);
        assert!(
            revalidate(&home, &replacement)
                .await
                .unwrap_err()
                .to_string()
                .contains("review again")
        );
        let removed = prepare(&home, &carrier, &request, None).await?;
        assert!(removed.attempts.is_empty() && removed.guard_recovery()?.is_empty());
        assert!(removed.same_review(&revalidate(&home, &removed).await?));
        revision.set(4);
        let remote = prepare(&home, &carrier, &request, None).await?;
        assert!(remote.attempts.is_empty() && remote.guard_recovery()?.is_empty());
        assert_eq!(remote.unverified[0].id, web);
        Ok(())
    };
    tokio::select! { result = check => result, result = daemon => result }
}

#[test]
fn carrier_review_retains_originals_across_route_changes_and_new_commands() -> Result<()> {
    let (mut dir, new_host, web) = directory()?;
    let home = tempfile::tempdir()?;
    let first = Cohort::load(home.path(), &dir, &BTreeSet::new(), true)?;
    let request = first.children[&web].request;
    dir.nodes.get_mut(&web).unwrap().hosted_by = Some(new_host);
    dir.revision += 1;
    let second = Cohort::load(home.path(), &dir, &BTreeSet::new(), true)?;
    assert_eq!(second.children[&web].request, request);
    let another = tempfile::tempdir()?;
    assert!(
        Cohort::load(another.path(), &dir, &BTreeSet::new(), true)?
            .children
            .is_empty()
    );
    Cohort::load(another.path(), &dir, &BTreeSet::from([web.clone()]), false)?;
    assert!(
        Cohort::load(another.path(), &dir, &BTreeSet::new(), false)?
            .children
            .contains_key(&web)
    );
    dir.scope.interval = dir.revision + 1;
    dir.revision += 1;
    assert!(
        Cohort::load(home.path(), &dir, &BTreeSet::new(), true)?
            .children
            .is_empty()
    );
    Ok(())
}

#[test]
fn restored_socket_and_matching_signed_route_are_both_required() -> Result<()> {
    let (mut dir, new_host, web) = directory()?;
    let home = tempfile::tempdir()?;
    let cohort = Cohort::load(home.path(), &dir, &BTreeSet::new(), true)?;
    let child = &cohort.children[&web];
    let now = auth::now()?;
    let mut replies = Observations::new();
    let ready = Handoff::Ready {
        host: new_host.clone(),
        epoch: 2,
        generation: 3,
        expires_at: child.deadline()?,
    };
    replies.insert(web.clone(), (child.request, ready.clone()));
    assert_eq!(
        outcome(&dir, &web, child, &replies, now).err(),
        Some("route_unconfirmed")
    );
    dir.nodes.get_mut(&web).unwrap().hosted_by = Some(new_host.clone());
    assert_eq!(
        outcome(&dir, &web, child, &replies, now).unwrap().host.id,
        new_host
    );
    assert_eq!(
        outcome(&dir, &web, child, &replies, child.deadline()?).err(),
        Some("expired")
    );
    replies.insert(
        web.clone(),
        (
            child.request,
            Handoff::Pending {
                expires_at: child.deadline()?,
            },
        ),
    );
    assert_eq!(
        outcome(&dir, &web, child, &replies, now).err(),
        Some("pending")
    );
    replies.insert(
        web.clone(),
        (child.request, unavailable("https://example.invalid/secret")),
    );
    assert_eq!(
        outcome(&dir, &web, child, &replies, now).err(),
        Some("readiness_unknown")
    );
    replies.insert(web.clone(), (Uuid::now_v7(), ready));
    assert_eq!(
        outcome(&dir, &web, child, &replies, now).err(),
        Some("not_polled")
    );
    Ok(())
}
