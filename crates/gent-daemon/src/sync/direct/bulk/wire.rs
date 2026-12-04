//! One bounded, receiver-paced offset request per bidirectional QUIC stream.
use super::*;
use crate::store::direct_files::DirectFileUnavailable;
use iroh::endpoint::{RecvStream, SendStream};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(super) const MAX_RANGE: usize = 16 * 1024 * 1024;
pub(super) const CHECK: Duration = Duration::from_secs(5);
const HEADER: usize = 29;
const SUCCESS: u8 = 0;
const UNAVAILABLE: u8 = 1;

fn range_digest(header: &[u8], data: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"gent/file-range/1\0")
        .chain_update(header)
        .chain_update(data)
        .finalize()
        .into()
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Op {
    Read = 1,
    Complete = 2,
    Cancel = 3,
}

#[derive(Clone)]
pub(super) struct Access {
    pub peer: String,
    pub message: String,
    pub endpoint: EndpointId,
}

impl Access {
    pub(super) async fn apply<T: Send + 'static>(
        &self,
        store: SharedStore,
        operation: impl FnOnce(&mut Store, &Access) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let access = self.clone();
        local(store, move |s| {
            ensure!(
                s.direct_settings()?.udp
                    && s.direct_binding(access.endpoint, false)?.0 == access.peer,
                "direct peer or UDP policy changed"
            );
            operation(s, &access)
        })
        .await
    }

    pub(super) async fn admit(&self, store: SharedStore) -> Result<()> {
        tokio::time::timeout(
            IDLE,
            admission::direct(store.clone(), self.endpoint, vec![self.peer.clone()]),
        )
        .await??;
        self.apply(store, |_, _| Ok(())).await
    }

    pub(super) async fn check(&self, store: SharedStore, offset: u64, sending: bool) -> Result<()> {
        tokio::time::timeout(
            IDLE,
            admission::direct(store.clone(), self.endpoint, vec![self.peer.clone()]),
        )
        .await??;
        self.apply(store, move |s, a| {
            s.direct_file_check(&a.peer, &a.message, offset, sending)
        })
        .await
    }

    // A slow but progressing stream can continue for hours. While QUIC is flow
    // controlled, a policy change still interrupts it at the next check.
    async fn guarded<T>(
        &self,
        store: SharedStore,
        offset: u64,
        sending: bool,
        io: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::pin!(io);
        loop {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(CHECK) => {
                    tokio::time::timeout(IDLE, self.check(store.clone(), offset, sending)).await??;
                }
                result = &mut io => return result,
            }
        }
    }

    pub(super) async fn fail(
        &self,
        store: SharedStore,
        sending: bool,
        reason: &'static str,
    ) -> Result<()> {
        self.apply(store, move |s, a| {
            s.direct_file_fail(&a.peer, &a.message, sending, reason)
        })
        .await
    }
}

async fn write_progress(send: &mut SendStream, mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        let n = tokio::time::timeout(IDLE, send.write(data)).await??;
        ensure!(n > 0, "QUIC write stalled");
        data = &data[n..];
    }
    Ok(())
}

async fn read_progress(recv: &mut RecvStream, mut data: &mut [u8]) -> Result<()> {
    while !data.is_empty() {
        let n = tokio::time::timeout(IDLE, recv.read(data))
            .await??
            .context("short file range")?;
        ensure!(n > 0, "empty QUIC read");
        data = &mut data[n..];
    }
    Ok(())
}

pub(super) async fn serve(
    conn: &Connection,
    store: SharedStore,
    peer: String,
    metrics: &Metrics,
    slots: &Semaphore,
) -> Result<()> {
    loop {
        let (mut send, recv) = conn.accept_bi().await?;
        // Each connection has at most one outstanding request in this handler.
        // The global FIFO semaphore also bounds disk readers and range buffers.
        let permit = slots.acquire().await?;
        let result = serve_request(
            conn.remote_id(),
            &peer,
            store.clone(),
            &mut send,
            recv,
            metrics,
        )
        .await;
        if result
            .as_ref()
            .is_err_and(|e| e.downcast_ref::<DirectFileUnavailable>().is_some())
        {
            let _ = tokio::time::timeout(IDLE, send.write_all(&[UNAVAILABLE])).await;
            let _ = send.finish();
        }
        drop(permit);
    }
}

async fn serve_request(
    endpoint: EndpointId,
    peer: &str,
    store: SharedStore,
    send: &mut SendStream,
    mut recv: RecvStream,
    metrics: &Metrics,
) -> Result<()> {
    let header = tokio::time::timeout(IDLE, recv.read_to_end(HEADER)).await??;
    ensure!(header.len() == HEADER, "invalid file request");
    let access = Access {
        peer: peer.to_owned(),
        endpoint,
        message: Uuid::from_slice(&header[1..17])?.to_string(),
    };
    let offset = u64::from_be_bytes(header[17..25].try_into()?);
    let length = u32::from_be_bytes(header[25..29].try_into()?) as usize;
    ensure!(
        length <= MAX_RANGE && offset.checked_add(length as u64).is_some(),
        "invalid requested file range"
    );
    access.admit(store.clone()).await?;
    match header[0] {
        1 => {
            let source = access
                .apply(store.clone(), move |s, a| {
                    s.direct_file_source(&a.peer, &a.message, offset)
                })
                .await?;
            let read = tokio::task::spawn_blocking(move || {
                let data = source.read(offset, length)?;
                ensure!(data.len() == length, "source range length changed");
                let digest = range_digest(&header, &data);
                Ok::<_, anyhow::Error>((data, digest))
            })
            .await?;
            if read
                .as_ref()
                .is_err_and(|e| e.downcast_ref::<DirectFileUnavailable>().is_some())
            {
                access.fail(store.clone(), true, "source changed").await?;
            }
            let (data, digest) = read?;
            access.admit(store.clone()).await?;
            access
                .apply(store.clone(), move |s, a| {
                    s.direct_file_served(&a.peer, &a.message, offset, length)
                })
                .await?;
            let delivery = access
                .guarded(store, offset, true, async {
                    write_progress(send, &[SUCCESS]).await?;
                    write_progress(send, &digest).await?;
                    write_progress(send, &data).await?;
                    send.finish()?;
                    ensure!(
                        send.stopped().await?.is_none(),
                        "file receiver stopped the range"
                    );
                    Ok(())
                })
                .await;
            if delivery.is_err() {
                // finish() can leave unsent or unacknowledged bytes in QUIC.
                let _ = send.reset(1u32.into());
                return Ok(());
            }
            metrics
                .bulk_sent
                .fetch_add(length as u64, Ordering::Relaxed);
        }
        op if length == 0 && (op == Op::Complete as u8 || op == Op::Cancel as u8) => {
            access
                .apply(store, move |s, a| {
                    if op == Op::Complete as u8 {
                        s.direct_file_ack(&a.peer, &a.message, offset)
                    } else {
                        s.direct_file_peer_cancel(&a.peer, &a.message)
                    }
                })
                .await?;
            write_progress(send, &[SUCCESS]).await?;
            send.finish()?;
        }
        _ => anyhow::bail!("invalid file operation"),
    }
    Ok(())
}

pub(super) async fn request(
    conn: &Connection,
    store: SharedStore,
    access: &Access,
    op: Op,
    offset: u64,
    len: usize,
) -> Result<(Vec<u8>, Duration)> {
    let mut header = [0; HEADER];
    header[0] = op as u8;
    header[1..17].copy_from_slice(Uuid::parse_str(&access.message)?.as_bytes());
    header[17..25].copy_from_slice(&offset.to_be_bytes());
    header[25..].copy_from_slice(&u32::try_from(len)?.to_be_bytes());
    if op == Op::Read {
        access.check(store.clone(), offset, false).await?;
    } else {
        access.admit(store.clone()).await?;
    }
    let (mut send, mut recv) = tokio::time::timeout(IDLE, conn.open_bi()).await??;
    write_progress(&mut send, &header).await?;
    send.finish()?;
    let io = async {
        let mut status = [0; 1];
        read_progress(&mut recv, &mut status).await?;
        if status[0] == UNAVAILABLE && op == Op::Read {
            access.check(store.clone(), offset, false).await?;
            access
                .fail(store.clone(), false, "source unavailable")
                .await?;
        }
        ensure!(status[0] == SUCCESS, "direct file request unavailable");
        let mut data = vec![0; len];
        let transfer_started = Instant::now();
        if op == Op::Read {
            let mut digest = [0; 32];
            read_progress(&mut recv, &mut digest).await?;
            read_progress(&mut recv, &mut data).await?;
            data = tokio::task::spawn_blocking(move || {
                ensure!(
                    range_digest(&header, &data) == digest,
                    "direct file digest mismatch"
                );
                Ok::<_, anyhow::Error>(data)
            })
            .await??;
        }
        tokio::time::timeout(IDLE, recv.read_to_end(0)).await??;
        Ok((data, transfer_started.elapsed()))
    };
    if op == Op::Read {
        access.guarded(store.clone(), offset, false, io).await
    } else {
        io.await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_integrity_binds_the_request_to_its_bytes() {
        let mut request = [0; HEADER];
        request[0] = Op::Read as u8;
        request[1..17].copy_from_slice(Uuid::new_v4().as_bytes());
        request[17..25].copy_from_slice(&(1u64 << 40).to_be_bytes());
        request[25..].copy_from_slice(&4u32.to_be_bytes());
        let digest = range_digest(&request, b"data");
        for index in [0, 1, 17, 25] {
            let mut other = request;
            other[index] ^= 1;
            assert_ne!(digest, range_digest(&other, b"data"));
        }
        assert_ne!(digest, range_digest(&request, b"Data"));
    }
}
