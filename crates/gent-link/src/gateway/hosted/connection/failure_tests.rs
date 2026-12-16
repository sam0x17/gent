use super::*;
use axum::{http::StatusCode, routing::post};
use std::sync::atomic::AtomicUsize;

const ID: &str = "060b05fb-e815-4412-a777-0815bab5ccfe";

fn request() -> HttpRequest {
    HttpRequest {
        id: ID.into(),
        method: "POST".into(),
        path: "/mcp".into(),
        headers: vec![("authorization".into(), "Bearer fixture-secret".into())],
        body_base64: STANDARD.encode(br#"{"arguments":{"chat":"fixture-private"}}"#),
    }
}

#[tokio::test]
async fn local_http_failure_passes_through_without_replaying_the_call() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let app = Router::new().route(
        "/mcp",
        post(move || async move {
            observed.fetch_add(1, Ordering::Relaxed);
            (StatusCode::SERVICE_UNAVAILABLE, "private response")
        }),
    );
    let response = handle(ID.into(), Frame::Request(request()), app, "localhost", None).await;
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(response.id, ID);
    assert_eq!(response.status, 503);
    assert_eq!(
        STANDARD.decode(response.body_base64).unwrap(),
        b"private response"
    );
}

#[tokio::test]
async fn invalid_request_body_never_reaches_checkpoint_or_diagnostics() {
    let mut input = request();
    input.body_base64 = "!fixture-private!".into();
    let mut progress = Progress::new();
    let mut flushed = false;
    let checkpoint = async {
        flushed = true;
        Ok(())
    };
    let result = dispatch(
        Router::new(),
        "localhost",
        input,
        &mut progress,
        Some(checkpoint),
    )
    .await;
    assert!(!flushed);
    let mut event = None;
    let response = finish(
        ID.into(),
        progress,
        result,
        |stage, cause, status, local| {
            event = Some((stage, cause, status, local));
        },
    );
    assert_eq!(
        event,
        Some((Stage::Dispatch, Cause::InvalidBody, Some(502), None))
    );
    assert_eq!(response.status, 502);
}

#[tokio::test]
async fn checkpoint_failure_retains_local_status_but_only_returns_the_generic_502() {
    let app = Router::new().route("/mcp", post(|| async { "private local result" }));
    let mut progress = Progress::new();
    let checkpoint = async { anyhow::bail!(gent_daemon::hosted::PendingFileUpload) };
    let result = dispatch(app, "localhost", request(), &mut progress, Some(checkpoint)).await;
    let mut event = None;
    let response = finish(
        ID.into(),
        progress,
        result,
        |stage, cause, status, local| event = Some((stage, cause, status, local)),
    );
    assert_eq!(
        event,
        Some((
            Stage::Checkpoint,
            Cause::UploadPending,
            Some(502),
            Some(200)
        ))
    );
    assert_eq!(response.id, ID);
    assert_eq!(response.status, 502);
    assert_eq!(
        STANDARD.decode(response.body_base64).unwrap(),
        b"Gent could not return this result; retain the original request ID and check status before repeating work"
    );
}

#[tokio::test]
async fn deadlines_identify_the_pending_stage() {
    for stage in [Stage::Dispatch, Stage::Checkpoint] {
        let mut progress = Progress::new();
        let app = Router::new().route(
            "/mcp",
            post(move || async move {
                if stage == Stage::Dispatch {
                    std::future::pending::<()>().await;
                }
                "response"
            }),
        );
        let operation = dispatch(
            app,
            "localhost",
            request(),
            &mut progress,
            Some(std::future::pending()),
        );
        let result = timeout(Duration::from_millis(5), operation)
            .await
            .unwrap_or_else(|elapsed| Err(elapsed.into()));
        let mut event = None;
        let response = finish(
            ID.into(),
            progress,
            result,
            |stage, cause, status, local| event = Some((stage, cause, status, local)),
        );
        let expected_local = (stage == Stage::Checkpoint).then_some(200);
        assert_eq!(
            event,
            Some((stage, Cause::Timeout, Some(502), expected_local))
        );
        assert_eq!(response.status, 502);
    }
}

#[test]
fn internal_error_detection_only_matches_small_top_level_rpc_errors() {
    let error = br#"{"id":"fixture-private","jsonrpc":"2.0","error":{"code":-32603,"message":"Bearer fixture-secret","data":{"path":"/private/fixture"}}}"#;
    assert!(internal_rpc_error(error));
    assert!(!internal_rpc_error(
        br#"{"jsonrpc":"2.0","result":{"error":{"code":-32603}}}"#
    ));
    assert!(!internal_rpc_error(
        br#"{"jsonrpc":"2.0","error":{"code":-32602,"message":"-32603"}}"#
    ));
    assert!(!internal_rpc_error(br#"{"error":{"code":-32603}}"#));
    let mut oversized = error.to_vec();
    oversized.resize(8193, b' ');
    assert!(!internal_rpc_error(&oversized));
}

#[tokio::test]
async fn pending_storage_retries_only_the_checkpoint_under_the_original_response() {
    let dispatches = Arc::new(AtomicUsize::new(0));
    let observed = dispatches.clone();
    let app = Router::new().route(
        "/mcp",
        post(move || async move {
            observed.fetch_add(1, Ordering::Relaxed);
            "original result"
        }),
    );
    let mut attempts = 0;
    let checkpoint = checkpoint_after_files(|| {
        attempts += 1;
        std::future::ready(if attempts == 1 {
            Err(gent_daemon::hosted::PendingFileUpload.into())
        } else {
            Ok(())
        })
    });
    let mut progress = Progress::new();
    let result = dispatch(app, "localhost", request(), &mut progress, Some(checkpoint)).await;
    let response = finish(ID.into(), progress, result, |_, _, _, _| {
        panic!("unexpected failure")
    });
    assert_eq!(attempts, 2);
    assert_eq!(dispatches.load(Ordering::Relaxed), 1);
    assert_eq!(
        STANDARD.decode(response.body_base64).unwrap(),
        b"original result"
    );

    let mut denied = 0;
    let result = checkpoint_after_files(|| {
        denied += 1;
        std::future::ready(Err(anyhow::anyhow!("web carrier grant lost")))
    })
    .await;
    assert!(result.is_err());
    assert_eq!(denied, 1);
}
