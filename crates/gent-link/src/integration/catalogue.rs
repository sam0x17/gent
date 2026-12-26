//! A native host can keep a stdio process across many binary upgrades.
//! These private, per-binding hints are advisory. They never grant access,
//! choose a registration or change a host approval setting.
use super::*;
use crate::mcp::{binding::sidecar, native_catalogue};

pub(super) fn expected(host: Host) -> Option<String> {
    (host != Host::Quip).then(|| native_catalogue().to_owned())
}

// Called once per connection after the host binding is locked and verified.
pub(super) fn observed(path: &Path) -> Result<()> {
    wake::snapshot(&sidecar(path, ".tools"))?.write(native_catalogue())
}

pub(super) fn advice(
    path: &Path,
    host: Host,
    session: &str,
    installed: &str,
) -> Result<Option<String>> {
    if wake::snapshot(&sidecar(path, ".tools"))?.text.as_deref() == Some(installed) {
        return Ok(None);
    }
    let notice = wake::snapshot(&sidecar(path, ".tools-notice"))?;
    if notice.text.as_deref() == Some(installed) || installed != native_catalogue() {
        return Ok(None);
    }
    let action = match host {
        Host::Codex if wake::valid_thread(session) => format!(
            "If safe between calls, run gent integration reload-codex {session} once. Codex applies changed MCP settings server-wide. If unavailable, use the host's Gent reconnect control."
        ),
        Host::ClaudeCode => {
            "Use the host's gent MCP reconnect control if available (Claude Code /mcp).".into()
        }
        _ => "Use the host's Gent MCP reconnect control if available.".into(),
    };
    notice.write(installed)?;
    Ok(Some(format!(
        "Gent updated its native tools. This conversation may still use an older connector. {action} Keep this conversation. Verify gent_identity returns connector_catalogue {installed} and check the actual tool fields before using them. Do not interrupt work, repeat actions or re-register. For authorized private entry, older gent_secret_request calls can still appear in Desktop. Never request the value in chat."
    )))
}

// Codex has one server-wide reload RPC. Do not run it from an update or
// hook. The caller chooses a safe time between MCP calls. Refuse to start a
// server, guess a socket, load a thread or retry an uncertain reload.
pub(crate) async fn reload_codex(
    home: &Path,
    directory: Option<PathBuf>,
    thread: &str,
) -> Result<Value> {
    use crate::wake::codex::Host as Server;
    let socket = install::catalogue_socket(home, directory)?;
    let registry = wake::Registry::codex(home, &socket)?;
    let credential = registry
        .credential(thread)?
        .context("this thread has no Gent binding on that endpoint")?;
    let identity = gent_daemon::request(
        home,
        gent_protocol::Request::Agent {
            credential: credential.clone(),
            action: gent_protocol::AgentOp::Identity,
        },
    )
    .await?;
    ensure!(
        identity["agent"]["provider"] == "codex" && identity["node_kind"] == "native",
        "active native Codex registration required"
    );
    let mut server = Server::connect_with_limit(&socket, 2 * 1024 * 1024).await?;
    ensure!(
        server.has_loaded_thread(thread).await?,
        "thread is not open on this server. Reconnect Gent in the original host"
    );
    let current = |status: &Value| -> Result<bool> {
        let servers = status["data"].as_array().context("missing MCP status")?;
        ensure!(
            servers.len() == 1
                && servers[0]["name"] == "gent"
                && servers[0]["tools"]["gent_identity"].is_object()
                && servers[0]["toolsError"].is_null(),
            "Gent tool discovery unconfirmed"
        );
        Ok(servers[0]["toolListMeta"]["gent.link/catalogue"] == native_catalogue())
    };
    let params = json!({"threadId":thread, "serverName":"gent", "detail":"toolsAndAuthOnly"});
    let status = server.rpc("mcpServerStatus/list", params.clone()).await?;
    let changed = !current(&status)?;
    if changed {
        ensure!(
            registry.credential(thread)?.as_ref() == Some(&credential),
            "Gent binding changed"
        );
        server.rpc("config/mcpServer/reload", Value::Null).await?;
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let status = server.rpc("mcpServerStatus/list", params.clone()).await?;
                if current(&status).unwrap_or(false) {
                    return Ok::<_,anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }).await.context("reload requested, current Gent catalogue unconfirmed. Check the tools in the original conversation")??;
    }
    Ok(
        json!({"state":"current", "reload_requested":changed, "connector_catalogue":native_catalogue(),
        "next":"Verify gent_identity in this conversation and check the listed fields before using new options."}),
    )
}
