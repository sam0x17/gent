use super::{connect, wire};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use tokio_tungstenite::tungstenite::{Message, handshake::derive_accept_key, protocol::Role};
use tokio_tungstenite::{WebSocketStream, tungstenite::Error};

async fn read_upgrade(socket: &mut TcpStream) -> String {
    let mut reader = BufReader::new(socket);
    let mut request = String::new();
    loop {
        let start = request.len();
        assert!(reader.read_line(&mut request).await.unwrap() > 0);
        if &request[start..] == "\r\n" {
            return request;
        }
    }
}

#[tokio::test]
async fn old_relay_conflict_immediately_recovers_authenticated_v2_hints() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/watch", listener.local_addr().unwrap());
    let (relay, _) = crate::sync::test_http::server(vec![]).await;
    let server = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await.unwrap();
        let offered = read_upgrade(&mut first).await.to_ascii_lowercase();
        assert!(offered.contains("x-gent-peer-session: 2\r\n"));
        assert!(offered.contains("x-gent-peer-handoff: 1\r\n"));
        first
            .write_all(b"HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        drop(first);
        let (mut second, _) = listener.accept().await.unwrap();
        let request = read_upgrade(&mut second).await;
        let headers = request.to_ascii_lowercase();
        assert!(headers.contains("authorization: bearer test\r\n"));
        assert!(headers.contains("x-gent-watch: 2\r\n"));
        assert!(!headers.contains(wire::HEADER));
        assert!(!headers.contains(wire::HANDOFF));
        let key = request
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-key"))
            .unwrap()
            .1
            .trim();
        let accept = derive_accept_key(key.as_bytes());
        second.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").as_bytes()).await.unwrap();
        let mut socket = WebSocketStream::from_raw_socket(second, Role::Server, None).await;
        socket
            .send(Message::text(r#"{"version":2,"event":"ready"}"#))
            .await
            .unwrap();
    });
    let (mut socket, negotiated, passive) = tokio::time::timeout(
        Duration::from_secs(3),
        connect(&relay, &url, true, true, None, None),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!negotiated);
    assert!(!passive);
    let ready = socket.next().await.unwrap().unwrap().into_text().unwrap();
    assert_eq!(ready.as_str(), r#"{"version":2,"event":"ready"}"#);
    server.await.unwrap();
}

#[tokio::test]
async fn authorization_denial_does_not_retry_as_hint_only() {
    let (relay, requests) = crate::sync::test_http::server(vec![(401, vec![])]).await;
    let mut url = relay.origin.join("v1/watch").unwrap();
    url.set_scheme("ws").unwrap();
    let error = connect(&relay, url.as_str(), true, true, None, None)
        .await
        .unwrap_err();
    assert!(
        matches!(error.downcast_ref::<Error>(), Some(Error::Http(r)) if r.status().as_u16() == 401)
    );
    assert_eq!(requests.await.unwrap().len(), 1);
}

#[tokio::test]
async fn service_watch_sends_its_verified_revision_and_requires_enforcement_on_upgrade() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v3/v1/watch", listener.local_addr().unwrap());
    let (relay, _) = crate::sync::test_http::server(vec![]).await;
    let server = tokio::spawn(async move {
        for marked in [false, true] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_upgrade(&mut stream).await;
            assert!(request.starts_with("GET /v3/v1/watch "));
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("x-gent-revision: 13\r\n")
            );
            let key = request
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-key"))
                .unwrap()
                .1
                .trim();
            let accept = derive_accept_key(key.as_bytes());
            let feature = if marked {
                "X-Gent-Suspension: 1\r\n"
            } else {
                ""
            };
            stream.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\n{feature}\r\n").as_bytes()).await.unwrap();
        }
    });
    let error = connect(&relay, &url, false, false, Some(13), None)
        .await
        .unwrap_err();
    assert_eq!(super::super::safe_reason(&error), "relay_upgrade_required");
    assert!(
        connect(&relay, &url, false, false, Some(13), None)
            .await
            .is_ok()
    );
    server.await.unwrap();
}

#[tokio::test]
async fn a_live_incumbent_never_downgrades_to_hints() {
    let active = uuid::Uuid::new_v4();
    let header = format!("x-gent-machine: {active}\r\n");
    let (relay, requests) =
        crate::sync::test_http::service(vec![(423, vec![], header.leak())]).await;
    let url = format!("ws://{}/v3/v1/watch", relay.origin.authority());
    let error = connect(&relay, &url, true, true, Some(3), Some(active))
        .await
        .unwrap_err();
    let collision = error.downcast_ref::<super::Conflict>().unwrap();
    assert_eq!(collision.other, active);
    assert!(!collision.selected_elsewhere);
    let requests = requests.await.unwrap();
    assert_eq!(requests.len(), 1);
}
