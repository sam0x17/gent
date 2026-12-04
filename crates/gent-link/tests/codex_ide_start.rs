//! Exercise the installed shell launcher in separate editor processes.
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::UnixListener,
    process::{Child, Command},
    time::{sleep, timeout},
};
use tokio_tungstenite::{accept_async, tungstenite::Message};

const INVOCATION: &[&str] = &[
    "-c",
    "features.code_mode_host=true",
    "-c",
    "features.windows_sandbox_service=true",
    "app-server",
    "--analytics-default-enabled",
];
const INIT: &str = r#"{"method":"initialize","id":"editor"}"#;
const RESPONSE: &str = r#"{"id":"editor","result":{}}"#;

struct Fixture {
    _temp: tempfile::TempDir,
    user: PathBuf,
    profile: PathBuf,
    settings: PathBuf,
    socket: PathBuf,
}

impl Fixture {
    fn install(custom: bool) -> Result<Self> {
        let temp = tempfile::tempdir_in("/tmp")?;
        let user = temp.path().canonicalize()?;
        let state = user.join("gent");
        gent_daemon::config::initialize(&state, "ide-start")?;
        let profile = user.join("selected profile");
        let settings = user.join("settings.json");
        let default = profile.join("app-server-control/app-server-control.sock");
        let socket = if custom {
            user.join("custom.sock")
        } else {
            default
        };
        let mut install = std::process::Command::new(env!("CARGO_BIN_EXE_gent"));
        install
            .arg("--home")
            .arg(&state)
            .args([
                "integration",
                "install",
                "codex",
                "--vscode",
                "--vscode-settings",
            ])
            .arg(&settings)
            .arg("--config-dir")
            .arg(&profile);
        if custom {
            install.arg("--wake-socket").arg(&socket);
        }
        let output = install
            .env("HOME", &user)
            .env("TOKIO_WORKER_THREADS", "2")
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bin = user.join(".local/bin");
        fs::create_dir_all(&bin)?;
        let native = bin.join("codex");
        fs::write(
            &native,
            r#"#!/bin/sh
[ "$#" = 3 ] && [ "$1" = app-server ] && [ "$2" = daemon ] && [ "$3" = start ] || exit 2
printf 'start\n' >> "$CODEX_HOME/starts" || exit 3
printf '{"status":"%s","socketPath":"%s"}\n' "${START_STATUS:-started}" "${START_SOCKET:-$CODEX_HOME/app-server-control/app-server-control.sock}"
"#,
        )?;
        fs::set_permissions(&native, fs::Permissions::from_mode(0o700))?;
        Ok(Self {
            _temp: temp,
            user,
            profile,
            settings,
            socket,
        })
    }

    fn command(&self, executable: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(executable);
        command
            .current_dir(&self.user)
            .env("HOME", &self.user)
            .env("CODEX_HOME", &self.profile)
            .env("PATH", "")
            .env("TOKIO_WORKER_THREADS", "2")
            .env_remove("START_SOCKET")
            .env_remove("START_STATUS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }

    fn window(&self) -> Command {
        let mut command = self.command(self.profile.join("gent-vscode-codex"));
        command.args(INVOCATION);
        command
    }

    fn cli_start(&self) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_gent"));
        command
            .arg("--json")
            .arg("--home")
            .arg(self.user.join("gent"))
            .args(["integration", "start", "codex"]);
        command
    }

    fn listen(&self) -> Result<UnixListener> {
        let parent = self.socket.parent().unwrap();
        fs::create_dir_all(parent)?;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        let listener = UnixListener::bind(&self.socket)?;
        fs::set_permissions(&self.socket, fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    async fn wait_for_start(&self) -> Result<()> {
        timeout(Duration::from_secs(5), async {
            while !self.profile.join("starts").exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .context("window did not invoke the native daemon")?;
        Ok(())
    }
}

async fn serve(listener: UnixListener, clients: usize) -> Result<()> {
    for _ in 0..clients {
        let (stream, _) = listener.accept().await?;
        let mut ws = accept_async(stream).await?;
        let first = ws
            .next()
            .await
            .context("missing initialize")??
            .into_text()?;
        if first == INIT {
            ws.send(Message::Text(RESPONSE.into())).await?;
        } else {
            // The CLI verifies the daemon by listing the first page of loaded threads.
            let init: serde_json::Value = serde_json::from_str(&first)?;
            assert_eq!(init["params"]["clientInfo"]["name"], "gent-wake");
            for method in ["initialize", "initialized", "thread/loaded/list"] {
                let request = if method == "initialize" {
                    init.clone()
                } else {
                    serde_json::from_str(
                        &ws.next()
                            .await
                            .context("incomplete CLI probe")??
                            .into_text()?,
                    )?
                };
                assert_eq!(request["method"], method);
                let result = match method {
                    "initialize" => serde_json::json!({}),
                    "initialized" => continue,
                    _ => serde_json::json!({"data": [], "nextCursor": null}),
                };
                let reply = serde_json::json!({"id":request["id"], "result": result});
                ws.send(Message::Text(reply.to_string().into())).await?;
            }
        }
        ws.close(None).await?;
    }
    Ok(())
}

#[tokio::test]
async fn cli_cold_start_and_five_windows_launch_once_then_reuse_without_locking() -> Result<()> {
    let f = Fixture::install(false)?;
    let cli = f.cli_start().spawn()?;
    f.wait_for_start().await?;
    let lock = fs::File::open(f.profile.join(".gent-codex.lock"))?;
    let busy = fs2::FileExt::try_lock_exclusive(&lock).unwrap_err();
    assert_eq!(busy.kind(), std::io::ErrorKind::WouldBlock);

    let mut windows = Vec::new();
    for _ in 0..5 {
        windows.push(tokio::spawn(initialized(f.window().spawn()?)));
    }
    let server = tokio::spawn(serve(f.listen()?, 8));
    timeout(Duration::from_secs(10), async {
        let output = cli.wait_with_output().await?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let status: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(status["action"], "started");
        assert_eq!(status["runtime"]["connected"], true);
        for window in windows {
            window.await??;
        }
        // Both warm paths must finish even while an independent caller holds the lock.
        fs2::FileExt::try_lock_exclusive(&lock)?;
        initialized(f.window().spawn()?).await?;
        let warm = f
            .cli_start()
            .args(["--host-binary", "./must-not-execute"])
            .output()
            .await?;
        assert!(
            warm.status.success(),
            "{}",
            String::from_utf8_lossy(&warm.stderr)
        );
        let status: serde_json::Value = serde_json::from_slice(&warm.stdout)?;
        assert_eq!(status["action"], "already_running");
        assert!(status["native_start"].is_null());
        server.await?
    })
    .await??;
    assert_eq!(fs::read_to_string(f.profile.join("starts"))?, "start\n");
    Ok(())
}

async fn initialized(mut child: Child) -> Result<()> {
    let mut input = child.stdin.take().unwrap();
    input.write_all(format!("{INIT}\n").as_bytes()).await?;
    let result = child.wait_with_output().await?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&result.stdout)?,
        format!("{RESPONSE}\n")
    );
    Ok(())
}

#[tokio::test]
async fn five_cold_windows_and_a_warm_window_share_one_native_start() -> Result<()> {
    let f = Fixture::install(false)?;
    let mut windows = Vec::new();
    for _ in 0..5 {
        windows.push(tokio::spawn(initialized(f.window().spawn()?)));
    }
    f.wait_for_start().await?;
    let listener = f.listen()?;
    let server = tokio::spawn(serve(listener, 6));
    timeout(Duration::from_secs(10), async {
        for window in windows {
            window.await??;
        }
        initialized(f.window().spawn()?).await?;
        server.await?
    })
    .await??;
    assert_eq!(fs::read_to_string(f.profile.join("starts"))?, "start\n");
    Ok(())
}

#[tokio::test]
async fn refused_default_socket_reconnects_after_already_running_receipt() -> Result<()> {
    let f = Fixture::install(false)?;
    drop(f.listen()?);
    let window = tokio::spawn(initialized(
        f.window().env("START_STATUS", "alreadyRunning").spawn()?,
    ));
    f.wait_for_start().await?;
    fs::remove_file(&f.socket)?;
    timeout(Duration::from_secs(5), serve(f.listen()?, 1)).await??;
    window.await??;
    assert_eq!(fs::read_to_string(f.profile.join("starts"))?, "start\n");
    Ok(())
}

#[tokio::test]
async fn custom_socket_connects_directly_and_never_starts_a_daemon() -> Result<()> {
    let f = Fixture::install(true)?;
    let listener = f.listen()?;
    let window = tokio::spawn(initialized(f.window().spawn()?));
    timeout(Duration::from_secs(5), serve(listener, 1)).await??;
    window.await??;
    for _ in 0..2 {
        let result = f.window().output().await?;
        assert!(!result.status.success());
        assert!(std::str::from_utf8(&result.stderr)?.contains("custom Codex socket"));
        if f.socket.exists() {
            fs::remove_file(&f.socket)?;
        }
    }
    assert!(!f.profile.join("starts").exists());
    Ok(())
}

#[tokio::test]
async fn unsafe_sockets_and_recursive_executables_fail_before_native_start() -> Result<()> {
    let f = Fixture::install(false)?;
    let listener = f.listen()?;
    fs::set_permissions(&f.socket, fs::Permissions::from_mode(0o666))?;
    let result = f.window().output().await?;
    assert!(!result.status.success());
    assert!(std::str::from_utf8(&result.stderr)?.contains("socket must be private"));
    drop(listener);
    fs::remove_file(&f.socket)?;
    let parent = f.socket.parent().unwrap();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o777))?;
    let result = f.window().output().await?;
    assert!(!result.status.success());
    assert!(std::str::from_utf8(&result.stderr)?.contains("unsafe Codex control directory"));
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&f.profile, fs::Permissions::from_mode(0o777))?;
    let result = f.window().output().await?;
    assert!(!result.status.success());
    assert!(std::str::from_utf8(&result.stderr)?.contains("unsafe Codex configuration directory"));
    fs::set_permissions(&f.profile, fs::Permissions::from_mode(0o700))?;
    let native = f.user.join(".local/bin/codex");
    fs::remove_file(&native)?;
    symlink(f.profile.join("gent-vscode-codex"), native)?;
    let result = f.window().output().await?;
    assert!(!result.status.success());
    assert!(std::str::from_utf8(&result.stderr)?.contains("select the native Codex executable"));
    assert!(!f.profile.join("starts").exists());
    Ok(())
}

#[tokio::test]
async fn unexpected_daemon_socket_and_changed_settings_fail_before_forwarding() -> Result<()> {
    let f = Fixture::install(false)?;
    let result = f
        .window()
        .env("START_SOCKET", "/unexpected.sock")
        .output()
        .await?;
    assert!(!result.status.success());
    assert!(std::str::from_utf8(&result.stderr)?.contains("unexpected socket"));
    fs::remove_file(f.profile.join("starts"))?;

    let mut window = f.window().spawn()?;
    let mut input = window.stdin.take().unwrap();
    input.write_all(format!("{INIT}\n").as_bytes()).await?;
    f.wait_for_start().await?;
    fs::write(&f.settings, "{}")?;
    let listener = f.listen()?;
    let (stream, _) = timeout(Duration::from_secs(5), listener.accept()).await??;
    let mut ws = accept_async(stream).await?;
    let result = window.wait_with_output().await?;
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(!matches!(ws.next().await, Some(Ok(Message::Text(_)))));
    Ok(())
}
