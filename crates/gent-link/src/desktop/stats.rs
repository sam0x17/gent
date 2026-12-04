//! Read the CLI’s local owner snapshot and format it once for both native views.
use super::model::byte_size;
use crate::{display::visible, owner};
use gent_protocol::{OwnerOp, stats::Stats};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Stats,
    RefreshStats,
}

fn count(number: u64) -> String {
    let mut text = number.to_string();
    let mut index = text.len();
    while index > 3 {
        index -= 3;
        text.insert(index, ',');
    }
    text
}

fn timestamp(seconds: Option<i64>) -> String {
    seconds
        .and_then(|time| chrono::DateTime::from_timestamp(time, 0))
        .map(|time| time.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "—".into())
}

fn label(name: &str, id: &str) -> String {
    visible(if name.trim().is_empty() { id } else { name })
}

fn view(snapshot: Stats) -> Value {
    let coverage = &snapshot.coverage;
    let summary = format!(
        "{} of {} cluster nodes reporting · {} fresh. {} Hosted chats count under their physical node.",
        coverage.reporting_nodes,
        coverage.expected_nodes,
        coverage.fresh_nodes,
        if coverage.complete {
            "Showing the latest reports on this node."
        } else {
            "Partial coverage. Totals include the latest available reports."
        }
    );
    let traffic = snapshot.outbound;
    let recoveries = snapshot.babysitter;
    let (outbound, babysitter) = if coverage.reporting_nodes == 0 {
        (
            "Awaiting node reports.".into(),
            "Awaiting node reports.".into(),
        )
    } else {
        (
            format!(
                "Accepted sends: {}   ·   Total payload: {}\nUTF-8 text: {}   ·   Original attachments: {}\nEach accepted send counts once. Retries add nothing.",
                count(traffic.messages),
                byte_size(traffic.bytes),
                byte_size(traffic.text_bytes),
                byte_size(traffic.attachment_bytes)
            ),
            format!(
                "Ordinary chat continuations: {}   ·   Goal resumes: {}\nCounts confirmed submissions to the chat host. Goal tracking starts on each reporting node’s tracking date.",
                count(recoveries.ordinary_submitted),
                count(recoveries.goal_submitted),
            ),
        )
    };
    let rows: Vec<_> = snapshot
        .top_senders
        .into_iter()
        .map(|sender| {
            json!({
                "chat_id": visible(&sender.chat_id),
                "name": label(&sender.name, &sender.chat_id),
                "messages": count(sender.traffic.messages),
                "bytes": byte_size(sender.traffic.bytes),
            })
        })
        .collect();
    let optional_count = |n: Option<u64>| n.map(count).unwrap_or_else(|| "—".into());
    let nodes: Vec<_> = snapshot.nodes.into_iter().map(|entry| {
        let traffic = entry.outbound.as_ref();
        let babysitter = entry.babysitter.as_ref();
        let tracking = entry.coverage.as_ref();
        json!({
            "name": label(&entry.node.name, &entry.node.id),
            "status": visible(&entry.status),
            "messages": optional_count(traffic.map(|t| t.messages)),
            "bytes": traffic.map(|t| byte_size(t.bytes)).unwrap_or_else(|| "—".into()),
            "ordinary": optional_count(babysitter.map(|b| b.ordinary_submitted)),
            "goals": optional_count(babysitter.map(|b| b.goal_submitted)),
            "as_of": timestamp(entry.as_of),
            "started": timestamp(tracking.map(|t| t.tracking_started_at)),
            "backfill": tracking.map(|t| visible(&t.backfill).replace('_', " ")).unwrap_or_else(|| "—".into()),
            "older_daemon": tracking.map(|t| visible(&t.older_daemon_activity).replace('_', " ")).unwrap_or_else(|| "—".into()),
            "id": visible(&entry.node.id),
        })
    }).collect();
    json!({"page":"stats", "coverage":summary, "outbound":outbound, "babysitter":babysitter,
        "rows":rows, "nodes":nodes})
}

fn refresh_notice(refresh: Option<&gent_protocol::stats::Refresh>) -> String {
    let Some(refresh) = refresh else {
        return "Showing cached figures. Update the local daemon to refresh peers.".into();
    };
    let mut notice = format!(
        "Node reports confirmed on refresh: {} of {}.",
        refresh.confirmed_nodes, refresh.expected_nodes
    );
    if refresh.confirmed_nodes < refresh.expected_nodes {
        notice.push_str(" Other nodes may be offline or still responding. Totals include their last available reports.");
    }
    notice
}

impl Request {
    pub(super) async fn respond(self, home: &Path) -> Value {
        let result = match self {
            Self::Stats => owner(home, OwnerOp::Stats).await,
            Self::RefreshStats => crate::refresh_stats(home).await,
        };
        let notice = match result {
            Ok(value) => match serde_json::from_value::<Stats>(value) {
                Ok(snapshot) if snapshot.scope == "cluster" => {
                    let notice = match self {
                        Self::Stats => None,
                        Self::RefreshStats => Some(refresh_notice(snapshot.refresh.as_ref())),
                    };
                    let mut page = view(snapshot);
                    if let Some(notice) = notice {
                        page["notice"] = notice.into();
                    }
                    return page;
                }
                Ok(_) => {
                    "The daemon returned an unsupported Stats scope. Update Gent, then refresh."
                }
                Err(_) => {
                    "The daemon returned an unreadable Stats snapshot. Update Gent, then refresh."
                }
            },
            Err(error) if error.to_string() == "invalid request" => {
                "This daemon does not support Stats. Update the daemon, then refresh."
            }
            Err(_) if !home.join("config.toml").is_file() => {
                "Set up this node on the Nodes tab to view cluster stats."
            }
            Err(error) if error.to_string().starts_with("daemon unavailable;") => {
                "Stats unavailable. Start the local Gent daemon, then refresh."
            }
            Err(_) => "Stats unavailable. Check the local daemon and owner access, then refresh.",
        };
        json!({"page":"stats", "error":notice})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use gent_protocol::Response;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UnixListener,
    };

    async fn answer(listener: &UnixListener, operation: &str, response: Response) {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut frame = String::new();
        stream.read_line(&mut frame).await.unwrap();
        let gent_protocol::Request::Owner { action, .. } = serde_json::from_str(&frame).unwrap()
        else {
            panic!("Stats must use the local owner socket")
        };
        assert_eq!(
            serde_json::to_value(action).unwrap(),
            json!({"op":operation})
        );
        let mut bytes = serde_json::to_vec(&response).unwrap();
        bytes.push(b'\n');
        stream.get_mut().write_all(&bytes).await.unwrap();
    }

    #[tokio::test]
    async fn an_older_daemon_or_incomplete_snapshot_is_unavailable() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("fixture");
        gent_daemon::config::initialize(&home, "stats").unwrap();
        let listener = UnixListener::bind(home.join("daemon.sock")).unwrap();
        for (response, expected) in [
            (
                Response::Error("invalid request".into()),
                "does not support Stats",
            ),
            (Response::Ok(json!({})), "unreadable Stats snapshot"),
        ] {
            let (page, ()) = tokio::join!(
                Request::Stats.respond(&home),
                answer(&listener, "stats", response)
            );
            assert_eq!(page["page"], "stats");
            assert!(page["error"].as_str().unwrap().contains(expected));
            assert!(page.get("outbound").is_none() && page.get("nodes").is_none());
        }
    }

    #[tokio::test]
    async fn cached_reads_and_live_confirmations_use_distinct_owner_requests() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("fixture");
        gent_daemon::config::initialize(&home, "stats").unwrap();
        let listener = UnixListener::bind(home.join("daemon.sock")).unwrap();
        let cached = json!({
            "scope":"cluster", "outbound":{"messages":7,"text_bytes":40,"attachment_bytes":0,"bytes":40},
            "babysitter":{"ordinary_submitted":0,"goal_submitted":0}, "top_senders":[], "nodes":[],
            "coverage":{"reporting_nodes":2,"expected_nodes":2,"fresh_nodes":2,"complete":true}
        });
        let (page, ()) = tokio::join!(
            Request::Stats.respond(&home),
            answer(&listener, "stats", Response::Ok(cached.clone()))
        );
        assert!(page.get("notice").is_none());
        for confirmed in [1, 2] {
            let mut snapshot = cached.clone();
            snapshot["outbound"]["messages"] = 8.into();
            snapshot["refresh"] = json!({"confirmed_nodes":confirmed, "expected_nodes":2});
            let (page, ()) = tokio::join!(
                Request::RefreshStats.respond(&home),
                answer(&listener, "refresh_stats", Response::Ok(snapshot))
            );
            assert!(
                page["outbound"]
                    .as_str()
                    .unwrap()
                    .contains("Accepted sends: 8")
            );
            let notice = page["notice"].as_str().unwrap();
            assert!(notice.contains(&format!("{confirmed} of 2")));
            assert_eq!(notice.contains("offline"), confirmed < 2);
        }
        let old_daemon = async {
            answer(
                &listener,
                "refresh_stats",
                Response::Error("invalid request".into()),
            )
            .await;
            answer(&listener, "stats", Response::Ok(cached)).await;
        };
        let (page, ()) = tokio::join!(Request::RefreshStats.respond(&home), old_daemon);
        assert!(
            page["notice"]
                .as_str()
                .unwrap()
                .contains("Update the local daemon")
        );
        assert!(
            page["outbound"]
                .as_str()
                .unwrap()
                .contains("Accepted sends: 7")
        );
    }

    #[test]
    fn summary_and_tables_format_sizes_and_distinguish_missing_reports() {
        let traffic = json!({"bytes":34_987_938_479_834_798_u64, "text_bytes":0,
            "attachment_bytes":34_987_938_479_834_798_u64, "messages":u64::MAX});
        let mut sender = traffic.clone();
        sender["chat_id"] = "chat".into();
        sender["name"] = "Fixture".into();
        let page = view(serde_json::from_value(json!({
            "scope":"cluster", "outbound":traffic, "babysitter":{"ordinary_submitted":1_234,"goal_submitted":0},
            "coverage":{"reporting_nodes":1,"expected_nodes":2,"fresh_nodes":1,"complete":false},
            "top_senders":[sender], "nodes":[
                {"node":{"id":"one","name":"One"},"status":"fresh","outbound":traffic},
                {"node":{"id":"two","name":"Two"},"status":"missing"}
            ]
        })).unwrap());
        let outbound = page["outbound"].as_str().unwrap();
        assert!(outbound.contains("Accepted sends: 18,446,744,073,709,551,615"));
        assert!(outbound.contains("Total payload: 35 PB"));
        assert!(outbound.contains("UTF-8 text: 0 B"));
        assert!(outbound.contains("Original attachments: 35 PB"));
        for entry in [&page["rows"][0], &page["nodes"][0]] {
            assert_eq!(entry["bytes"], "35 PB");
            assert_eq!(entry["messages"], "18,446,744,073,709,551,615");
        }
        assert_eq!(page["nodes"][1]["bytes"], "—");
    }

    #[test]
    fn counts_preserve_exact_integers_and_group_large_values() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_000), "1,000");
        assert_eq!(count(u64::MAX), "18,446,744,073,709,551,615");
    }
}
