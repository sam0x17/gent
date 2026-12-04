//! Serve one real daemon request on a temporary socket without background sync.
use super::*;
use std::sync::Mutex;
use tokio::{net::UnixListener, sync::Semaphore};

pub(super) async fn call(home: &Path, store: Arc<Mutex<Store>>, request: Request) -> Result<Value> {
    with_client(home, store, crate::request(home, request)).await
}

pub(super) async fn with_client(
    home: &Path,
    store: Arc<Mutex<Store>>,
    client: impl Future<Output = Result<Value>>,
) -> Result<Value> {
    let socket = home.join("daemon.sock");
    let listener = UnixListener::bind(&socket)?;
    let serve = async {
        let (stream, _) = listener.accept().await?;
        let permit = Arc::new(Semaphore::new(1)).acquire_owned().await?;
        let uploads = Arc::new(Semaphore::new(1));
        let refresh_waiters = Arc::new(Semaphore::new(1));
        crate::serve(
            stream,
            store,
            uploads,
            permit,
            Arc::new(Value::Null),
            refresh_waiters,
        )
        .await
    };
    let (served, reply) = tokio::join!(serve, client);
    std::fs::remove_file(socket)?;
    served?;
    reply
}
