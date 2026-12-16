use super::*;

fn member(id: &str, key: u8) -> Member {
    Member {
        id: id.into(),
        name: id.into(),
        key: [key; 32],
    }
}

fn directory(host: &str) -> Value {
    json!([
        {"id":"web","name":"web","signing_key":vec![1;32],"hosted_by":host,
         "messaging_enabled":true,"revision":if host == "source" { 1 } else { 2 }},
        {"id":"source","name":"source","signing_key":vec![2;32],"hosted_by":null,
         "can_configure":true,"suspended":false,"messaging_enabled":true},
        {"id":"target","name":"target","signing_key":vec![3;32],"hosted_by":null,
         "can_configure":true,"suspended":false,"messaging_enabled":true}
    ])
}

type Reply = (u16, Vec<u8>);

fn pending() -> Reply {
    (
        200,
        serde_json::to_vec(&Handoff::Pending {
            expires_at: auth::now().unwrap() + 300,
        })
        .unwrap(),
    )
}

fn denied() -> Reply {
    (403, b"current configuration authority required".to_vec())
}

fn ready(host: &str, epoch: u64) -> Reply {
    let handoff = Handoff::Ready {
        host: host.into(),
        epoch,
        generation: 4,
        expires_at: auth::now().unwrap() + 45,
    };
    (200, serde_json::to_vec(&handoff).unwrap())
}

async fn poll(replies: Vec<Reply>, directories: Vec<Value>) -> Result<Outcome> {
    poll_to("target", replies, directories).await
}

async fn poll_to(target: &str, replies: Vec<Reply>, directories: Vec<Value>) -> Result<Outcome> {
    let reviewed = Preview {
        connector: member("web", 1),
        host: member("source", 2),
        destinations: vec![member("target", 3)],
        chats: vec![],
        cluster: "cluster".into(),
        revision: 1,
    };
    let request = Uuid::now_v7();
    let movement = Move {
        reviewed: &reviewed,
        target: reviewed.destination(target)?,
        request,
        deadline: auth::now()? + 300,
    };
    let mut replies = replies.into_iter();
    let mut directories = directories.into_iter();
    let result = movement
        .poll(
            &Progress::default(),
            Duration::ZERO,
            |operation| {
                assert_eq!(
                    serde_json::to_value(operation).unwrap(),
                    json!({"op":"move_connector","carrier":"source","target":target,"request_id":request})
                );
                std::future::ready(Ok(replies.next().expect("unexpected bridge call")))
            },
            || std::future::ready(Ok(directories.next().expect("unexpected directory read"))),
        )
        .await;
    assert_eq!(replies.len(), 0);
    assert_eq!(directories.len(), 0);
    result
}

#[tokio::test]
async fn admission_drift_repolls_the_original_move_until_receipt_and_route_agree() -> Result<()> {
    let result = poll(
        vec![
            pending(),
            denied(),
            ready("target", 6),
            denied(),
            ready("target", 7),
        ],
        vec![
            directory("source"),
            directory("source"),
            directory("target"),
            directory("target"),
        ],
    )
    .await?;
    assert_eq!(
        result,
        Outcome::Ready {
            epoch: 7,
            generation: 4
        }
    );
    Ok(())
}

#[tokio::test]
async fn initial_and_persistent_denials_surface_as_forbidden() {
    let initial = poll(vec![denied()], vec![]).await.unwrap_err();
    assert!(initial.to_string().contains("HTTP 403"));

    let mut replies = vec![pending()];
    replies.extend(vec![denied(); MAX_ADMISSION_RETRIES]);
    // Another pending observation must not replenish the retry budget.
    replies.extend([pending(), denied()]);
    let persistent = poll(replies, vec![directory("target"); MAX_ADMISSION_RETRIES])
        .await
        .unwrap_err();
    assert!(persistent.to_string().contains("HTTP 403"));
}

#[tokio::test]
async fn signed_destination_cannot_replace_a_matching_receipt() {
    let error = poll(
        vec![pending(), denied(), ready("elsewhere", 7)],
        vec![directory("target")],
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("invalid handoff receipt"));
}

#[tokio::test]
async fn an_accepted_move_cannot_fall_back_to_already_hosted() -> Result<()> {
    let missing = (
        200,
        br#"{"state":"unavailable","reason":"no_matching_move"}"#.to_vec(),
    );
    assert_eq!(
        poll_to("source", vec![missing.clone()], vec![directory("source")]).await?,
        Outcome::AlreadyHosted
    );
    let error = poll_to(
        "source",
        vec![pending(), denied(), missing],
        vec![directory("source")],
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("could not confirm"));
    Ok(())
}

#[tokio::test]
async fn changed_identities_or_unexpected_route_stop_admission_retries() {
    for index in 0..3 {
        let mut nodes = directory("target");
        nodes[index]["signing_key"] = json!(vec![9; 32]);
        let error = poll(vec![pending(), denied()], vec![nodes])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("signing key changed"));
    }
    let error = poll(vec![pending(), denied()], vec![directory("elsewhere")])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("different destination"));
}
