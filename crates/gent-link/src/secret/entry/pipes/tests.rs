//! Exercise the native connector against a disposable local protocol peer.
//! The daemon suite separately covers the QUIC stream and process boundary.
use super::*;
use std::os::unix::fs::PermissionsExt;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

async fn request(listener: &UnixListener) -> Result<(UnixStream, String)> {
    let mut socket = BufReader::new(listener.accept().await?.0);
    let mut line = String::new();
    socket.read_line(&mut line).await?;
    Ok((socket.into_inner(), line))
}

async fn respond(io: &mut UnixStream, data: Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(&gent_protocol::Response::Ok(data))?;
    bytes.push(b'\n');
    io.write_all(&bytes).await?;
    Ok(())
}

async fn identity_rpc(listener: &UnixListener) -> Result<()> {
    let (mut io, line) = request(listener).await?;
    assert_eq!(
        serde_json::from_str::<Value>(&line)?["action"]["op"],
        "identity"
    );
    respond(
        &mut io,
        json!({
            "node_kind":"native","messaging_enabled":true,"transport_node":"here",
            "cluster_id":"test","node_name":"Test","registration_generation":1,
            "agent":{"node_id":"here","id":"test-chat","name":"Fixture"}
        }),
    )
    .await
}

#[tokio::test]
async fn private_receive_installs_once_and_poll_never_reopens_a_stream() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let listener = UnixListener::bind(home.join("daemon.sock"))?;
    let id = Uuid::now_v7().to_string();
    let args = json!({"action":"secret_receive","destination":"chat","node":"destination",
        "command":["/fixture/bin/example","public-argument"],"purpose":"Private output","request_id":id});
    let rpc = async {
        identity_rpc(&listener).await?;
        let (mut io, line) = request(&listener).await?;
        let req: tunnel::Request =
            serde_json::from_str(line.strip_prefix("gent-tunnel/1 ").unwrap())?;
        assert!(req.chat && matches!(req.action, Action::Private {}));
        respond(
            &mut io,
            json!({"state":"allowed","node":"there","node_name":"destination","private_pipe":1}),
        )
        .await?;
        assert_eq!(io.read_u8().await?, 1);
        let Start::Produce {
            command,
            public_key,
        } = private::read(&mut io).await?
        else {
            anyhow::bail!("wrong action")
        };
        assert_eq!(command, ["/fixture/bin/example", "public-argument"]);
        let recipient: age::x25519::Recipient = public_key.parse().unwrap();
        let armor = age::encrypt_and_armor(&recipient, b"fixture-value\n")?;
        private::send(&mut io, &Reply::Sealed { armor }).await?;
        identity_rpc(&listener).await?;
        // Original and changed-argument status calls may check identity only.
        identity_rpc(&listener).await?;
        identity_rpc(&listener).await?;
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        let first = shell(home, "fixture".into(), args.clone()).await?;
        assert_eq!(first["state"], "installed");
        assert_eq!(first["created"], true);
        assert!(!first.to_string().contains("fixture-value"));
        let path = home.join("secrets").join(&id);
        assert_eq!(first["path"], json!(path));
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&path)?, b"fixture-value\n");
        let record = fs::read_to_string(job_path(home, &id))?;
        for forbidden in [
            "fixture-value",
            "public-argument",
            "AGE ENCRYPTED",
            "AGE-SECRET-KEY",
        ] {
            assert!(!record.contains(forbidden));
        }
        fs::remove_file(&path)?;
        let retry = shell(home, "fixture".into(), args.clone()).await?;
        assert_eq!(retry["created"], false);
        assert_eq!(retry["state"], "installed");
        assert!(!path.exists());
        let mut changed = args;
        changed["destination"] = json!("desktop");
        assert!(shell(home, "fixture".into(), changed).await.is_err());
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(8), async {
        tokio::try_join!(rpc, client)
    })
    .await??;
    Ok(())
}
