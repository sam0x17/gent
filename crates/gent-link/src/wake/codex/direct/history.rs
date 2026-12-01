//! Read persisted items for one known submission. Exhaust pagination before
//! using any input or final, since another user message can be on a later page.
use super::*;

pub(super) fn next_cursor(page: &Value, seen: &mut HashSet<String>) -> Result<Option<String>> {
    if page["nextCursor"].is_null() {
        return Ok(None);
    }
    let next = page["nextCursor"]
        .as_str()
        .context("invalid native cursor")?;
    ensure!(
        !next.is_empty() && next.len() <= 512 && seen.insert(next.into()),
        "invalid native pagination"
    );
    Ok(Some(next.into()))
}

pub(super) async fn hydrate(host: &mut Host, thread: &str, metadata: &Value) -> Result<Value> {
    let turn = metadata["id"].as_str().context("missing turn ID")?;
    let mut cursor = None;
    let mut cursors = HashSet::new();
    let mut ids = HashSet::new();
    let mut items = Vec::new();
    let mut bytes = 0;
    for _ in 0..128 {
        let mut page = host.rpc("thread/items/list", json!({
            "threadId":thread, "turnId":turn, "sortDirection":"asc", "limit":32, "cursor":cursor,
            "deferOutput":{"commandExecution":true,"mcpToolCall":true}
        })).await?;
        cursor = next_cursor(&page, &mut cursors)?;
        let entries = page
            .get_mut("data")
            .and_then(Value::as_array_mut)
            .context("invalid native item page")?;
        ensure!(
            entries.len() <= 32 && (cursor.is_none() || !entries.is_empty()),
            "invalid native item page size"
        );
        for entry in entries {
            ensure!(
                entry["turnId"] == turn,
                "item belongs to another native turn"
            );
            let item = entry["item"].take();
            let id = item["id"].as_str().context("missing native item ID")?;
            ensure!(
                !id.is_empty() && id.len() <= 256 && ids.insert(id.to_owned()),
                "invalid native item ID"
            );
            let kind = item["type"].as_str().context("missing native item type")?;
            ensure!(!kind.is_empty(), "empty native item type");
            if matches!(kind, "userMessage" | "agentMessage") {
                ensure!(
                    entry["outputDeferred"] != true,
                    "native message was deferred"
                );
                bytes += item.to_string().len();
                ensure!(bytes <= HISTORY_BYTES, "native turn messages too large");
                items.push(item);
            } else {
                // Preserve position for the phase-less trailing answer rule.
                items.push(Value::Null);
            }
        }
        if cursor.is_none() {
            let mut turn = metadata.clone();
            turn["items"] = Value::Array(items);
            turn["itemsView"] = json!("full");
            return Ok(turn);
        }
    }
    anyhow::bail!("native item history exceeds collection limit")
}
