//! Recover native answers using the host's input identity, never the latest
//! assistant text from an arbitrary turn. Reading history never starts work.
use super::*;
use gent_protocol::wake::WakeRecord;
use std::collections::HashSet;

const HISTORY_BYTES: usize = 32 * 1024 * 1024;

mod history;

fn matched(turn: &Value, record: &WakeRecord) -> Result<bool> {
    let items = turn["items"]
        .as_array()
        .context("missing native turn items")?;
    let users: Vec<_> = items
        .iter()
        .filter(|i| i["type"] == "userMessage" && i["clientId"] == record.attempt_id)
        .collect();
    if users.len() != 1 {
        return Ok(false);
    }
    let content = users[0]["content"]
        .as_array()
        .context("missing native input")?;
    use sha2::{Digest, Sha256};
    Ok(content.len() == 1
        && content[0]["type"] == "text"
        && content[0]["text"].as_str().is_some_and(|text| {
            record
                .direct
                .as_ref()
                .is_some_and(|d| d.input_hash == format!("{:x}", Sha256::digest(text.as_bytes())))
        }))
}

fn answer(turn: &Value) -> Result<Option<String>> {
    match turn["status"].as_str() {
        Some("inProgress") => return Ok(None),
        Some("interrupted") => {
            return Ok(Some(
                "The remote turn was interrupted. Gent has not repeated the request.".into(),
            ));
        }
        Some("failed") => {
            return Ok(Some(
                "The remote turn failed. Gent has not repeated the request.".into(),
            ));
        }
        Some("completed") if turn["error"].is_null() => {}
        _ => anyhow::bail!("unrecognized native turn outcome"),
    }
    let items = turn["items"]
        .as_array()
        .context("missing native turn items")?;
    let final_messages: Vec<_> = items
        .iter()
        .filter(|i| i["type"] == "agentMessage" && i["phase"] == "final_answer")
        .collect();
    // Unknown phase is supported only for the final item, never a preamble
    // preceding tools. Exclude separately delivered asynchronous messages.
    let final_messages = if final_messages.is_empty() {
        items
            .last()
            .filter(|i| i["type"] == "agentMessage" && i["phase"].is_null())
            .into_iter()
            .collect()
    } else {
        final_messages
    };
    let mut parts = Vec::new();
    for item in final_messages {
        ensure!(
            item["delivery"].is_null()
                && item["moderation"]["moderated"] != true
                && item["questions"].is_null(),
            "native response requires host handling"
        );
        parts.push(
            item["text"]
                .as_str()
                .context("missing native response text")?,
        );
    }
    let text = parts.join("\n\n");
    if text.is_empty() {
        return Ok(Some(
            "The remote turn completed without a text response.".into(),
        ));
    }
    ensure!(
        text.len() <= gent_protocol::MAX_TEXT_BYTES,
        "native response exceeds Gent message size"
    );
    Ok(Some(text))
}

pub(super) async fn collect(
    home: &Path,
    socket: &Path,
    thread: &str,
    credential: &str,
    submitted_reply: Option<(&str, &str)>,
) -> Result<()> {
    let target = WakeTarget::Codex {
        thread_id: thread.into(),
    };
    let pending = agent(home, credential, AgentOp::WakeDirectPending { target }).await?;
    let pending = pending["pending"]
        .as_array()
        .context("invalid direct wake list")?;
    let mut pending = pending
        .iter()
        .map(|v| {
            Ok((
                serde_json::from_value::<WakeRecord>(v["record"].clone())?,
                v["automatic_reply"]
                    .as_bool()
                    .context("invalid direct reply flag")?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some((recipient, message)) = submitted_reply {
        pending.retain(|(record, reply)| {
            *reply
                && record.agent == recipient
                && record.message_id == message
                && record.submission_id.is_some()
        });
    }
    if pending.is_empty() {
        return Ok(());
    }
    if pending.iter().any(|(r, _)| r.submission_id.is_some()) {
        let result = tokio::time::timeout(
            RPC_TIMEOUT,
            scan(home, socket, thread, credential, &mut pending, true),
        )
        .await
        .context("native reply collection timed out")
        .and_then(|result| result);
        if submitted_reply.is_some() || pending.is_empty() {
            return result;
        }
        // Older adapters could journal a queue ID. An attached coordinator
        // can still find that input by client ID and hash in full history.
    }
    scan(home, socket, thread, credential, &mut pending, false).await
}

async fn scan(
    home: &Path,
    socket: &Path,
    thread: &str,
    credential: &str,
    pending: &mut Vec<(WakeRecord, bool)>,
    exact: bool,
) -> Result<()> {
    let target = WakeTarget::Codex {
        thread_id: thread.into(),
    };
    let mut failed = false;
    let mut host = Host::connect_with_limit(socket, HISTORY_BYTES).await?;
    let (view, limit) = if exact {
        ("notLoaded", 128)
    } else {
        ("full", 16)
    };
    let mut submissions: HashSet<_> = pending
        .iter()
        .filter_map(|(r, _)| r.submission_id.clone())
        .collect();
    let mut cursors = HashSet::new();
    let mut cursor = None;
    for _ in 0..128 {
        let page = host.rpc("thread/turns/list", json!({"threadId":thread,"limit":limit,"sortDirection":"desc","itemsView":view,"cursor":cursor})).await?;
        let turns = page["data"]
            .as_array()
            .context("invalid native turn page")?;
        ensure!(turns.len() <= limit, "oversized native turn page");
        for turn in turns {
            let id = turn["id"].as_str().context("missing native turn ID")?;
            let known = submissions.remove(id);
            if exact && !known {
                continue;
            }
            // Only a full turn proves isolation. Summary and notLoaded are
            // native views with deliberately incomplete item arrays.
            let hydrated;
            let turn = match turn.get("itemsView") {
                Some(view) if view == "full" => turn,
                None if !exact => turn, // Legacy response to a full-view request.
                view if known && view.is_none_or(|v| v == "notLoaded" || v == "summary") => {
                    hydrated = history::hydrate(&mut host, thread, turn).await?;
                    &hydrated
                }
                _ => continue,
            };
            let mut handled = Vec::new();
            for (index, (record, automatic_reply)) in pending.iter().enumerate() {
                if (exact && record.submission_id.as_deref() != Some(id)) || !matched(turn, record)?
                {
                    continue;
                }
                ensure!(
                    crate::integration::wake::valid_thread(id),
                    "invalid native turn ID"
                );
                let result = async {
                    agent(
                        home,
                        credential,
                        AgentOp::WakeDirectObserve {
                            message_id: record.message_id.clone(),
                            attempt_id: record.attempt_id.clone(),
                            target: target.clone(),
                            turn_id: id.into(),
                        },
                    )
                    .await?;
                    // A steered turn may contain unrelated user work or more
                    // than one relay request. Observe its intake, but require
                    // an explicit relay response instead of forwarding a mixed
                    // final answer to every sender.
                    if *automatic_reply
                        && isolated(turn)
                        && let Some(text) = answer(turn)?
                    {
                        agent(
                            home,
                            credential,
                            AgentOp::WakeDirectComplete {
                                message_id: record.message_id.clone(),
                                attempt_id: record.attempt_id.clone(),
                                target: target.clone(),
                                turn_id: id.into(),
                                text,
                            },
                        )
                        .await?;
                    }
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                failed |= result.is_err();
                handled.push(index);
            }
            for index in handled.into_iter().rev() {
                pending.remove(index);
            }
        }
        if pending.is_empty() || (exact && submissions.is_empty()) {
            break;
        }
        cursor = history::next_cursor(&page, &mut cursors)?;
        if cursor.is_none() {
            break;
        }
        ensure!(!turns.is_empty(), "empty native continuation page");
    }
    ensure!(!failed, "one or more native replies could not be collected");
    Ok(())
}

fn isolated(turn: &Value) -> bool {
    turn["items"].as_array().is_some_and(|items| {
        items
            .iter()
            .filter(|item| item["type"] == "userMessage")
            .count()
            == 1
    })
}

#[cfg(test)]
mod tests;
