use super::*;
use axum::{Json, Router, routing::get};
use serde_json::json;

#[tokio::test]
async fn exact_release_asset_requires_matching_tag_and_complete_verified_bytes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut build = crate::build_info::current();
    build.version = "1.2.3".into();
    build.commit = "b".repeat(40);
    let name = format!("gent-desktop-{}", build.target);
    let bytes = b"synthetic desktop bytes";
    let digest = format!("sha256:{:x}", Sha256::digest(bytes));
    let location = format!("/v1.2.3/{name}");
    let release = json!({"tag_name":"v1.2.3","draft":false,"prerelease":false,
        "assets":[{"name":name,"digest":digest,"size":bytes.len(),"state":"uploaded",
            "browser_download_url":format!("{origin}{location}")}]});
    let mut corrupt = release.clone();
    corrupt["assets"][0]["digest"] = format!("sha256:{}", "0".repeat(64)).into();
    let api = Router::new()
        .route("/releases/tags/v1.2.3", get(async move || Json(release)))
        .route(
            "/corrupt/releases/tags/v1.2.3",
            get(async move || Json(corrupt)),
        )
        .route(
            "/git/ref/tags/v1.2.3",
            get(async || Json(json!({"object":{"type":"tag","sha":"a".repeat(40)}}))),
        )
        .route(
            &format!("/git/tags/{}", "a".repeat(40)),
            get(async || Json(json!({"object":{"type":"commit","sha":"b".repeat(40)}}))),
        )
        .route(
            "/corrupt/git/ref/tags/v1.2.3",
            get(async || Json(json!({"object":{"type":"commit","sha":"b".repeat(40)}}))),
        )
        .route(&location, get(async move || bytes.as_slice()));
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let client = Client::new();
    let mut output = tempfile::NamedTempFile::new().unwrap();
    assert!(
        from_release(&client, &origin, &origin, &build, output.as_file_mut())
            .await
            .unwrap()
    );
    assert_eq!(std::fs::read(output.path()).unwrap(), bytes);
    assert!(
        from_release(
            &client,
            &format!("{origin}/corrupt"),
            &origin,
            &build,
            output.as_file_mut()
        )
        .await
        .is_err()
    );
    build.commit = "c".repeat(40);
    let mut unpublished = tempfile::tempfile().unwrap();
    assert!(
        !from_release(&client, &origin, &origin, &build, &mut unpublished)
            .await
            .unwrap()
    );
    assert_eq!(unpublished.metadata().unwrap().len(), 0);
    build.version = "1.2.4".into();
    assert!(
        !from_release(&client, &origin, &origin, &build, &mut unpublished)
            .await
            .unwrap()
    );
    server.abort();
}
