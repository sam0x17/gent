//! Read-only observations of one Quip daemon. Session registration belongs
//! to the native chat because project definitions can shadow the global server.
use crate::integration::quip::Profile;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::Path;
use tokio::io::{AsyncBufRead, AsyncWrite, BufReader};

pub(super) const SCOPE: &str = "Register from an eligible Quip chat with gent_register. Its registration is visible through the cluster chat directory.";

pub(in crate::integration) async fn probe(binary: &Path, profile: &Profile) -> Result<Value> {
    use std::process::Stdio;
    // "rpc" proxies one peer-credential-checked daemon connection. Keep that
    // connection across both queries so a socket replacement cannot mix profiles.
    let mut child = tokio::process::Command::new(binary)
        .env_clear()
        .current_dir("/")
        .arg("--state-dir")
        .arg(&profile.state)
        .arg("--config-dir")
        .arg(&profile.config)
        .arg("rpc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("cannot run the Quip CLI")?;
    let mut input = child.stdin.take().context("missing Quip stdin")?;
    let mut output = BufReader::new(child.stdout.take().context("missing Quip stdout")?);
    let runtime = inspect(&mut input, &mut output, profile).await;
    drop(input);
    drop(output);
    let exited = child.wait().await?;
    if exited.code() == Some(8) {
        return Ok(json!({"inspected":false, "daemon_connected":false,
            "state_dir":profile.state, "config_dir":profile.config,
            "error":"Quip could not reach the daemon for the selected profile"}));
    }
    let runtime = runtime?;
    ensure!(exited.success(), "Quip CLI failed during live inspection");
    Ok(runtime)
}

async fn inspect(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    profile: &Profile,
) -> Result<Value> {
    let lifecycle = quip_query(
        input,
        output,
        1,
        json!({"type":"lifecycle","data":{"type":"inspect"}}),
        "lifecycle",
    )
    .await?;
    let identity = &lifecycle["identity"];
    ensure!(
        identity["state_dir"].as_str().map(Path::new) == Some(&profile.state)
            && identity["config_dir"].as_str().map(Path::new) == Some(&profile.config),
        "Quip daemon reported a different profile"
    );
    let mut runtime = json!({"inspected":true,"daemon_connected":true,"state_dir":profile.state,
        "config_dir":profile.config, "scope":"daemon", "conversation_verified":false});
    let rows = quip_query(
        input,
        output,
        9,
        json!({"type":"get_mcp_status"}),
        "mcp_statuses",
    )
    .await
    .and_then(|rows| quip_global_server(&rows));
    runtime["mcp"] = rows.unwrap_or_else(|e| json!({"inspected":false,"error":e.to_string()}));
    Ok(runtime)
}

async fn quip_query(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    version: u32,
    action: Value,
    expected: &str,
) -> Result<Value> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
    let id = uuid::Uuid::new_v4().to_string();
    let mut frame =
        serde_json::to_vec(&json!({"version":version,"request_id":id,"action":action}))?;
    frame.push(b'\n');
    input
        .write_all(&frame)
        .await
        .context("Quip daemon unavailable")?;
    let mut bytes = Vec::new();
    output
        .take(1024 * 1024)
        .read_until(b'\n', &mut bytes)
        .await?;
    ensure!(
        bytes.last() == Some(&b'\n'),
        "Quip returned no complete bounded response"
    );
    let mut reply: Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid Quip daemon response"))?;
    ensure!(
        reply["version"] == version
            && reply["request_id"] == id
            && reply["result"]["Ok"]["type"] == expected,
        "Quip daemon did not confirm the requested observation"
    );
    Ok(reply["result"]["Ok"]["data"].take())
}

fn quip_global_server(rows: &Value) -> Result<Value> {
    // Quip omits source on global rows. A project definition can have the
    // same name, and its counts and errors belong exclusively to that project.
    let mut global = rows
        .as_array()
        .context("invalid Quip MCP status")?
        .iter()
        .filter(|row| {
            row["name"] == "gent"
                && (row.get("source").is_none() || row["source"] == "global")
                && row["project_root"].is_null()
        });
    let Some(row) = global.next() else {
        return Ok(json!({"inspected":true,"global_server_present":false}));
    };
    ensure!(
        global.next().is_none()
            && row["transport"] == "stdio"
            && row["enabled"].is_boolean()
            && row["connected_sessions"].as_u64().is_some(),
        "unrecognized global Gent MCP status"
    );
    Ok(
        json!({"inspected":true, "global_server_present":true, "enabled":row["enabled"],
        "connected_sessions":row["connected_sessions"]}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn only_the_daemon_bound_to_both_paths_can_report_global_mcp_status() {
        let profile = Profile {
            state: "/state".into(),
            config: "/config".into(),
        };
        for (state, config, matching_id) in [
            ("/state", "/config", true),
            ("/different", "/config", true),
            ("/state", "/different", true),
            ("/state", "/config", false),
        ] {
            let expected = state == "/state" && config == "/config" && matching_id;
            let (client, server) = tokio::io::duplex(4096);
            let server = tokio::spawn(async move {
                let (read, mut write) = tokio::io::split(server);
                let mut lines = BufReader::new(read).lines();
                let request: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(request["version"], 1);
                assert_eq!(
                    request["action"],
                    json!({"type":"lifecycle","data":{"type":"inspect"}})
                );
                let id = if matching_id {
                    request["request_id"].clone()
                } else {
                    json!("wrong-instance-request")
                };
                let lifecycle = json!({"version":1,"request_id":id,"result":{"Ok":{"type":"lifecycle","data":{
                    "identity":{"state_dir":state,"config_dir":config},"settings":{"error":"PRIVATE"}
                }}}});
                write
                    .write_all(format!("{lifecycle}\n").as_bytes())
                    .await
                    .unwrap();
                if expected {
                    let request: Value =
                        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                    assert_eq!(request["version"], 9);
                    assert_eq!(request["action"], json!({"type":"get_mcp_status"}));
                    let reply = json!({"version":9,"request_id":request["request_id"],"result":{"Ok":{
                        "type":"mcp_statuses","data":[
                            {"name":"gent","source":"project","project_root":"/PRIVATE","connected_sessions":8},
                            {"name":"gent","transport":"stdio","enabled":true,"connected_sessions":2,"last_error":"PRIVATE"}
                        ]
                    }}});
                    write
                        .write_all(format!("{reply}\n").as_bytes())
                        .await
                        .unwrap();
                }
                assert!(lines.next_line().await.unwrap().is_none());
            });
            let (read, mut write) = tokio::io::split(client);
            let result = inspect(&mut write, &mut BufReader::new(read), &profile).await;
            drop(write);
            if expected {
                let result = result.unwrap();
                assert_eq!(
                    result["mcp"],
                    json!({"inspected":true,"global_server_present":true,
                    "enabled":true,"connected_sessions":2})
                );
                assert_eq!(result["conversation_verified"], false);
                assert!(!result.to_string().contains("PRIVATE"));
            } else {
                assert!(result.is_err());
            }
            server.await.unwrap();
        }
    }

    #[test]
    fn project_rows_and_malformed_global_rows_cannot_establish_a_connection() {
        let project = json!({"name":"gent","source":"project","enabled":true,"transport":"stdio","connected_sessions":7});
        assert_eq!(
            quip_global_server(&json!([project])).unwrap()["global_server_present"],
            false
        );
        let global =
            json!({"name":"gent","enabled":true,"transport":"stdio","connected_sessions":0});
        assert!(quip_global_server(&json!([global, global])).is_err());
        assert!(quip_global_server(&json!([{"name":"gent","enabled":true}])).is_err());
    }
}
