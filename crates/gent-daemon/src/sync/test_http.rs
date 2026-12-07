//! Bounded HTTP fixture shared by transport tests. Status zero drops the response.
use super::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
type Requests = Vec<(String, Vec<u8>)>;
#[derive(Default)]
pub(crate) struct Reconciliation(transfer::State);

impl Reconciliation {
    pub(crate) async fn run(
        &mut self,
        store: SharedStore,
        relay: &Relay,
        entry: Stream,
    ) -> Result<Option<u64>> {
        let (health, wakeup) = {
            let s = store.lock().unwrap();
            (s.sync_health.clone(), s.sync_wakeup.clone())
        };
        let scoped = relay.for_stream(store.clone(), entry.clone()).await?;
        transfer::run(
            store,
            scoped,
            entry,
            health,
            &mut transfer::Prepared::new(wakeup),
            &mut self.0,
        )
        .await
    }
}

pub(crate) async fn server(responses: Vec<(u16, Vec<u8>)>) -> (Relay, JoinHandle<Requests>) {
    server_with_headers(
        responses
            .into_iter()
            .map(|(status, body)| (status, body, ""))
            .collect(),
    )
    .await
}
pub(super) async fn server_with_headers(
    responses: Vec<(u16, Vec<u8>, &'static str)>,
) -> (Relay, JoinHandle<Requests>) {
    fixture(responses, None).await
}

pub(crate) async fn service(
    responses: Vec<(u16, Vec<u8>, &'static str)>,
) -> (Relay, JoinHandle<Requests>) {
    fixture(responses, Some("Bearer gent_t1.synthetic")).await
}

async fn fixture(
    responses: Vec<(u16, Vec<u8>, &'static str)>,
    credential: Option<&'static str>,
) -> (Relay, JoinHandle<Requests>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (status, response, headers) in responses {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            let mut request = line.clone();
            let mut length = 0;
            let mut authenticated = false;
            loop {
                line.clear();
                socket.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                if line.starts_with("x-gent-revision:") || line.starts_with("x-gent-peers:") {
                    request.push_str(&line);
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap();
                    } else if name.eq_ignore_ascii_case("authorization") {
                        authenticated = credential == Some(value.trim());
                    }
                }
            }
            assert!(
                credential.is_none() || authenticated,
                "missing fixture credential"
            );
            assert!(length <= gent_protocol::transport_exchange::MAX_BYTES);
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await.unwrap();
            requests.push((request, body));
            // Simulate a committed upload whose HTTP response is lost.
            if status == 0 {
                continue;
            }
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 {status} Test\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(&response).await.unwrap();
        }
        requests
    });
    let mut headers = header::HeaderMap::new();
    if let Some(value) = credential {
        headers.insert(
            header::AUTHORIZATION,
            header::HeaderValue::from_static(value),
        );
    }
    (
        Relay {
            client: Client::builder()
                .default_headers(headers)
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
            origin: format!("http://{address}/").parse().unwrap(),
            authorization: header::HeaderValue::from_static(credential.unwrap_or("Bearer test")),
            batches: Arc::default(),
            states: Arc::default(),
            exchange: None,
            scope: None,
            cluster: None,
        },
        task,
    )
}
