//! A paired Inbox client. Only a loopback socket is opened. A dedicated HTTPS
//! origin can be supplied when using a trusted, Host-preserving reverse proxy.
use super::{
    client::{Client, Request},
    *,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::{
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
    sync::Arc,
};
use subtle::ConstantTimeEq;

#[derive(Clone)]
struct App {
    client: Client,
    origin: String,
    host: String,
    bearer: Arc<String>,
    loans: Arc<tokio::sync::Semaphore>,
}
fn key(path: &Path) -> Result<String> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    match options.open(path) {
        Ok(mut f) => {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes)
                .map_err(|_| anyhow::anyhow!("device key generation failed"))?;
            let token = format!("gent-inbox-{}", URL_SAFE_NO_PAD.encode(bytes));
            writeln!(f, "{token}")?;
            f.sync_all()?;
            Ok(token)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let meta = path.symlink_metadata()?;
            ensure!(
                meta.is_file()
                    && meta.mode() & 0o077 == 0
                    && meta.len() < 128
                    && meta.uid() == rustix::process::geteuid().as_raw(),
                "expected an owner-only device key file"
            );
            let token = std::fs::read_to_string(path)?.trim().to_owned();
            ensure!(
                token
                    .strip_prefix("gent-inbox-")
                    .is_some_and(|s| URL_SAFE_NO_PAD.decode(s).is_ok_and(|v| v.len() == 32)),
                "invalid Inbox device key"
            );
            Ok(token)
        }
        Err(e) => Err(e.into()),
    }
}
fn app(home: &Path, port: u16, origin: Option<String>, token: String) -> Result<App> {
    let origin = if let Some(raw) = origin {
        let url = url::Url::parse(&raw)?;
        ensure!(
            url.scheme() == "https" && url.origin().ascii_serialization() == raw,
            "use an exact HTTPS origin without a trailing slash"
        );
        raw
    } else {
        format!("http://127.0.0.1:{port}")
    };
    let host = origin.split_once("://").unwrap().1.to_owned();
    Ok(App {
        client: Client::new(home),
        origin,
        host,
        bearer: Arc::new(format!("Bearer {token}")),
        loans: Arc::new(tokio::sync::Semaphore::new(8)),
    })
}
async fn guard(
    State(app): State<App>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let headers = req.headers();
    let value = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    if value("host") != app.host {
        return StatusCode::FORBIDDEN.into_response();
    }
    if req.uri().path() == "/api"
        && (value("origin") != app.origin
            || !bool::from(
                value("authorization")
                    .as_bytes()
                    .ct_eq(app.bearer.as_bytes()),
            ))
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(_permit) = app.loans.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let mut response = next.run(req).await;
    let h = response.headers_mut();
    h.insert("content-security-policy","default-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'none'".parse().unwrap());
    h.insert("x-content-type-options", "nosniff".parse().unwrap());
    h.insert("referrer-policy", "no-referrer".parse().unwrap());
    h.insert("cache-control", "no-store".parse().unwrap());
    response
}
async fn api(State(app): State<App>, Json(req): Json<Request>) -> Json<Value> {
    Json(match app.client.run(req).await {
        Ok(result) => json!({"result":result}),
        Err(error) => json!({"error":error.to_string()}),
    })
}
fn routes(state: App) -> Router {
    let mut router = Router::new().route("/api", post(api));
    macro_rules! asset {
        ($path:literal,$file:literal,$mime:literal) => {
            router = router.route(
                $path,
                get(|| async {
                    (
                        [("content-type", $mime)],
                        include_str!(concat!("../desktop/tauri/ui/", $file)),
                    )
                }),
            );
        };
    }
    asset!("/", "inbox.html", "text/html; charset=utf-8");
    asset!(
        "/manifest.webmanifest",
        "manifest.webmanifest",
        "application/manifest+json"
    );
    asset!("/inbox.css", "inbox.css", "text/css");
    asset!("/style.css", "style.css", "text/css");
    asset!("/inbox-tags.js", "inbox-tags.js", "text/javascript");
    asset!("/outbox.js", "outbox.js", "text/javascript");
    asset!("/inbox.js", "inbox.js", "text/javascript");
    asset!("/alerts.js", "alerts.js", "text/javascript");
    asset!("/inkling.svg", "inkling.svg", "image/svg+xml");
    router
        .layer(DefaultBodyLimit::max(400_000))
        .layer(axum::middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}
pub(super) async fn serve(
    home: &Path,
    path: PathBuf,
    port: u16,
    origin: Option<String>,
) -> Result<Value> {
    ensure!(port != 0, "choose a fixed port");
    call(home, Action::Revision).await?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let state = app(home, port, origin, key(&path)?)?;
    eprintln!(
        "Gent Inbox listening on 127.0.0.1:{port} for {}. Pair using {}. Stop this command to disconnect.",
        state.origin,
        path.display()
    );
    axum::serve(listener, routes(state)).await?;
    Ok(Value::Null)
}
#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;
    #[tokio::test]
    async fn inbox_origin_and_pairing_are_both_required() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("token");
        let token = key(&path)?;
        assert_eq!(key(&path)?, token);
        assert!(
            app(
                tmp.path(),
                8267,
                Some("http://example.com".into()),
                token.clone()
            )
            .is_err()
        );
        let app = app(
            tmp.path(),
            8267,
            Some("https://inbox.example.com".into()),
            token,
        )?;
        let cases: [(&str, &str, &str, u16); 4] = [
            ("evil.example", &app.origin, &*app.bearer, 403),
            (&app.host, "https://other.example", &*app.bearer, 401),
            (&app.host, &app.origin, "Bearer wrong", 401),
            (&app.host, &app.origin, &*app.bearer, 200),
        ];
        for (host, origin, bearer, code) in cases {
            let r = axum::http::Request::post("/api")
                .header("content-type", "application/json")
                .header("host", host)
                .header("origin", origin)
                .header("authorization", bearer)
                .body(axum::body::Body::from(r#"{"action":{"kind":"paths"}}"#))?;
            let res = routes(app.clone()).oneshot(r).await?;
            assert_eq!(res.status().as_u16(), code);
            if code == 200 {
                assert_eq!(
                    axum::body::to_bytes(res.into_body(), 1000).await?,
                    r#"{"error":"unsupported inbox request"}"#
                )
            }
        }
        Ok(())
    }
}
