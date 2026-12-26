//! With UDP disabled at both ends a live third Gent node is the only path.
use super::*;
use crate::{
    sync::direct::Direct,
    tunnel::{self, Action, Output, Request as Local, Scope},
};
use std::sync::{Arc, Mutex};
use tokio::time::{Duration, timeout};

type Shared = Arc<Mutex<Store>>;

fn exchange(stores: &[Shared]) -> Result<()> {
    for _ in 0..64 {
        let mut progress = false;
        for (i, source) in stores.iter().enumerate() {
            let mut source = source.lock().unwrap();
            for out in source.data_streams()?.into_iter().filter(|s| s.outgoing) {
                for (j, dest) in stores.iter().enumerate() {
                    if i == j {
                        continue;
                    }
                    let mut dest = dest.lock().unwrap();
                    if !dest
                        .data_streams()?
                        .iter()
                        .any(|s| !s.outgoing && s.group == out.group)
                    {
                        continue;
                    }
                    source.data_prepare(&out.group)?;
                    let next = dest.data_next(&out.group)?;
                    if let Some(packet) = source.data_outgoing(&out.group, next)? {
                        dest.data_receive(&packet)?;
                        progress = true;
                    }
                    let receipt = dest.transport_receipt(&out.group, false)?;
                    source.transport_confirm(&out.group, false, Some(&receipt))?;
                }
            }
        }
        if !progress {
            return Ok(());
        }
    }
    anyhow::bail!("mesh did not settle")
}

#[tokio::test]
async fn tunnel_between_tcp_only_nodes_uses_enrolled_helper() -> Result<()> {
    let mut mesh = Mesh::new().await;
    for _ in 0..20 {
        mesh.round(true)
    }
    for (i, s) in mesh.stores.iter_mut().enumerate() {
        let transport = config::Transport {
            udp: false,
            helper: if i == 0 {
                config::Direct::Auto
            } else {
                config::Direct::Off
            },
            helper_port: Some(0),
            ..Default::default()
        };
        config::edit_local(mesh.homes[i].path(), |cfg| {
            cfg.extra
                .insert("transport".into(), toml::Value::try_from(transport)?);
            Ok(())
        })?;
        assert!(!s.configured_transport()?.udp);
        s.presence_tick()?;
    }
    for _ in 0..crate::messages::wire::NEGOTIATED.len() + 8 {
        mesh.round(false)
    }
    let keys: Vec<_> = mesh
        .homes
        .iter()
        .map(|h| config::read_private(&h.path().join("owner.key")))
        .collect::<Result<_>>()?;
    let ids: Vec<_> = mesh
        .stores
        .iter()
        .map(|s| s.local_node_id().to_string())
        .collect();
    let stores: Vec<_> = mesh
        .stores
        .into_iter()
        .map(|s| Arc::new(Mutex::new(s)))
        .collect();
    let mut direct = vec![];
    for s in &stores {
        let health = s.lock().unwrap().sync_health.clone();
        direct.push(Direct::start(s.clone(), health).await?.unwrap());
    }
    timeout(Duration::from_secs(25), async {
        loop {
            for (s, d) in stores.iter().zip(&direct) {
                d.advertise(s.clone()).await?
            }
            exchange(&stores)?;
            if !stores[1]
                .lock()
                .unwrap()
                .helper_hints(direct[2].endpoint().id())?
                .is_empty()
            {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    })
    .await??;
    let req = |i: usize, node: Option<String>, action: Action| Local {
        credential: keys[i].clone(),
        node,
        chat: false,
        action,
    };
    stores[2].lock().unwrap().local_tunnels(&req(
        2,
        None,
        Action::Set {
            scope: Scope::Human,
            subject: ids[1].clone(),
            allow: true,
        },
    ))?;
    let home = mesh.homes[1].path();
    let socket = home.join("daemon.sock");
    let listener = tokio::net::UnixListener::bind(&socket)?;
    let serve = async {
        let (stream, _) = listener.accept().await?;
        let mut stream = tokio::io::BufReader::new(stream);
        let mut line = vec![];
        tokio::io::AsyncBufReadExt::read_until(&mut stream, b'\n', &mut line).await?;
        crate::sync::direct::tunnel::local_rpc(
            stream,
            stores[1].clone(),
            line.strip_prefix(tunnel::PREFIX).unwrap(),
        )
        .await
    };
    let client = async {
        let socket = home.join("fixture-agent");
        let _listener = tokio::net::UnixListener::bind(&socket)?;
        let (view, mut stream, _agent) = tunnel::connect_inner(
            home,
            req(1, Some(ids[2].clone()), Action::Open { rows: 20, cols: 80 }),
            tunnel::agent::Source::at(&socket),
        )
        .await?;
        assert_eq!(view["ssh_agent_forwarded"], true);
        assert_eq!(view["route"]["path"], "helper");
        assert_eq!(view["route"]["helper"], ids[0]);
        tunnel::input(
            &mut stream,
            b"test -S \"$SSH_AUTH_SOCK\" && exit 13 || exit 15\n",
        )
        .await?;
        loop {
            if let Output::Exit(code) = tunnel::output(&mut stream).await? {
                assert_eq!(code, 13);
                break;
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(20), async {
        tokio::try_join!(serve, client)
    })
    .await??;
    Ok(())
}
