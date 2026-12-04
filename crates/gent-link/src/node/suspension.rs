//! Both operator interfaces review the same handoff and submit the same signed edit.
use super::other_member;
use crate::{
    configure_with_confirmation,
    display::visible,
    owner,
    web::suspension::{self, Chat, Plan, Progress},
};
use anyhow::{Context, Result, ensure};
use gent_protocol::{ConfigurationEdit, OwnerOp};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, IsTerminal, Write},
    path::Path,
};

pub(crate) enum Outcome {
    Finished(Value),
    Review(Box<Plan>),
}

pub(crate) async fn begin(
    home: &Path,
    request: &str,
    selector: &str,
    revision: Option<u64>,
    progress: &Progress,
) -> Result<Outcome> {
    uuid::Uuid::parse_str(request).context("invalid suspension request ID")?;
    progress.report("Checking the target node and its suspension state…");
    let nodes = owner(home, OwnerOp::Nodes).await?;
    let target = other_member(&nodes, selector)?;
    let id = target["id"].as_str().context("missing node ID")?;
    // An identical retry after a response loss or later resume must return its
    // original edit without starting another round of moves.
    match owner(
        home,
        OwnerOp::ConfigurationRequests {
            request_id: Some(request.into()),
        },
    )
    .await
    {
        Ok(saved) => {
            ensure!(
                saved["node_id"] == id && saved["suspended"] == true,
                "request ID already used for a different edit"
            );
            ensure!(
                saved["state"] != "rejected",
                "configuration request {request} rejected: {}",
                visible(saved["reason"].as_str().unwrap_or("unknown reason"))
            );
            return Ok(Outcome::Finished(saved));
        }
        Err(error) if error.to_string() == "unknown configuration request" => {}
        Err(error) => return Err(error),
    }
    let current = target["revision"]
        .as_u64()
        .context("missing signed node revision")?;
    ensure!(
        revision.is_none_or(|r| r == current),
        "suspension changed since this node was displayed; refresh Nodes"
    );
    if target["hosted_by"].is_string() {
        return Ok(Outcome::Finished(
            submit_edit(
                home,
                request,
                ConfigurationEdit::SetNodeSuspended {
                    node_id: id.into(),
                    suspended: true,
                    at_revision: Some(current),
                },
                progress,
            )
            .await?,
        ));
    }
    let plan = suspension::prepare(home, id, request, revision, progress).await?;
    if plan.recovery.is_empty() {
        Ok(Outcome::Finished(
            submit(home, request, &plan, progress).await?,
        ))
    } else {
        plan.guard_recovery().with_context(|| {
            format!(
                "{}\nRecovery details could not be verified. Refresh and retry.",
                review_text(&plan)
            )
        })?;
        Ok(Outcome::Review(Box::new(plan)))
    }
}

fn named(name: &str, id: &str) -> String {
    format!("{} ({})", visible(name), visible(id))
}

fn chat_lines(lines: &mut Vec<String>, chats: &[Chat], known: bool) {
    for chat in chats {
        lines.push(format!("  Chat {}", named(&chat.name, &chat.id)));
    }
    if !known {
        lines.push("  The visible chat list could not be verified.".into());
    } else if chats.is_empty() {
        lines.push("  No visible chats.".into());
    }
}

pub(crate) fn review_text(plan: &Plan) -> String {
    let mut lines = Vec::new();
    for row in &plan.moved {
        lines.push(format!(
            "Moved {} to {}",
            named(&row.name, &row.id),
            named(&row.host_name, &row.host)
        ));
        chat_lines(&mut lines, &row.chats, row.chats_known);
    }
    for row in &plan.recovery {
        let connector = named(&row.name, &row.id);
        match row.carrier.as_deref() {
            Some(id) if id == plan.carrier => lines.push(format!(
                "{connector} is hosted by {}. Suspending this host will block Gent messaging through this connector.",
                named(&plan.carrier_name, id)
            )),
            Some(id) => {
                let host = row.carrier_name.as_deref().map_or_else(|| visible(id), |name| named(name, id));
                lines.push(format!(
                    "{connector} is now hosted by {host}. Gent could not confirm the handoff from {}.",
                    visible(&plan.carrier_name)
                ));
            }
            None => lines.push(format!("{connector} has no verified host.")),
        }
        let reason = match row.reason.as_str() {
            "bridge_unavailable" => "Gent could not verify the handoff with the bridge.".into(),
            "no_standby" => "No replacement host is ready.".into(),
            "unseeded" => "No usable checkpoint is available.".into(),
            reason => format!("Handoff status: {}.", visible(&reason.replace('_', " "))),
        };
        lines.push(reason);
        chat_lines(&mut lines, &row.chats, row.chats_known);
    }
    if !plan.unverified.is_empty() {
        lines.push("Prior association with this host could not be verified for these remotely hosted connectors:".into());
        for row in &plan.unverified {
            lines.push(named(&row.name, &row.id));
        }
    }
    lines.join("\n")
}

fn handoff(plan: &Plan) -> Value {
    json!({"carrier":plan.carrier,"revision":plan.revision,"moved":plan.moved,
        "recovery":plan.recovery,"unverified":plan.unverified})
}

async fn submit_edit(
    home: &Path,
    request: &str,
    edit: ConfigurationEdit,
    progress: &Progress,
) -> Result<Value> {
    progress.report("Submitting the suspension request…");
    configure_with_confirmation(home, request, edit, || {
        progress.report("Waiting for cluster confirmation…");
    })
    .await
}

pub(crate) async fn submit(
    home: &Path,
    request: &str,
    reviewed: &Plan,
    progress: &Progress,
) -> Result<Value> {
    let fresh = suspension::revalidate(home, reviewed, progress).await?;
    ensure!(
        reviewed.same_review(&fresh),
        "The suspension review changed. Completed moves are retained. Review again before suspending.\n{}",
        review_text(&fresh)
    );
    let recovery = fresh.guard_recovery()?;
    let moved = fresh.guard_moves()?;
    let edit = if moved.is_empty() && recovery.is_empty() {
        ConfigurationEdit::SetNodeSuspended {
            node_id: fresh.carrier.clone(),
            suspended: true,
            at_revision: Some(fresh.revision),
        }
    } else if recovery.is_empty() {
        ConfigurationEdit::SuspendNodeAfterMigration {
            node_id: fresh.carrier.clone(),
            at_revision: fresh.revision,
            expires_at: fresh.expires_at,
            moved,
        }
    } else {
        ConfigurationEdit::SuspendNodeWithRecovery {
            node_id: fresh.carrier.clone(),
            at_revision: fresh.revision,
            expires_at: fresh.expires_at,
            moved,
            recovery,
        }
    };
    let details = review_text(&fresh);
    let result = submit_edit(home, request, edit, progress).await;
    let mut result = match result {
        Ok(result) => result,
        Err(error) => {
            let nodes = owner(home, OwnerOp::Nodes).await.ok();
            let observed = nodes
                .as_ref()
                .and_then(|list| list.as_array())
                .and_then(|list| {
                    list.iter()
                        .find(|n| n["id"] == fresh.carrier)
                        .and_then(|n| n["suspended"].as_bool())
                });
            let target = visible(&fresh.carrier_name);
            let state = match observed {
                Some(false) => format!("The latest signed configuration shows {target} is active."),
                Some(true) => {
                    format!("The latest signed configuration shows {target} is suspended.")
                }
                None => format!("Refresh Nodes to check whether {target} is suspended."),
            };
            let mut message = format!("{state}\nSuspension request {request}: {error:#}");
            if !details.is_empty() {
                message.push_str("\n\n");
                message.push_str(&details);
            }
            anyhow::bail!(message);
        }
    };
    let target = named(&fresh.carrier_name, &fresh.carrier);
    let mut notice = match result["state"].as_str() {
        Some("applied") => format!("Suspension applied. {target} is suspended."),
        Some("queued") => {
            format!("Suspension of {target} is queued. Awaiting cluster confirmation.")
        }
        _ => format!("Suspension of {target} is awaiting confirmation."),
    };
    notice.push_str(&format!(" Request {request}."));
    if !details.is_empty() {
        notice.push_str("\n\n");
        notice.push_str(&details);
        result["web_handoff"] = handoff(&fresh);
    }
    result["web_handoff_notice"] = notice.into();
    Ok(result)
}

fn confirm(input: impl BufRead, mut output: impl Write) -> Result<bool> {
    write!(output, "Suspend this node anyway? [y/N] ")?;
    output.flush()?;
    let mut line = String::new();
    input.take(128).read_line(&mut line)?;
    // A partial line, EOF, or terminal control sequence cannot authorize suspension.
    let answer = line
        .strip_suffix('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s));
    Ok(answer.is_some_and(|s| s.eq_ignore_ascii_case("y") || s.eq_ignore_ascii_case("yes")))
}

pub(crate) async fn cli(home: &Path, request: &str, selector: &str) -> Result<Value> {
    let progress = &Progress::default();
    let plan = match begin(home, request, selector, None, progress).await? {
        Outcome::Finished(result) => return Ok(result),
        Outcome::Review(plan) => plan,
    };
    let details = review_text(&plan);
    let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
    if interactive {
        eprintln!(
            "Review suspension of {}. Request {request}.\n{details}",
            named(&plan.carrier_name, &plan.carrier)
        );
        if confirm(io::stdin().lock(), io::stderr().lock())? {
            return submit(home, request, &plan, progress).await;
        }
    }
    let notice = format!(
        "Suspension withheld for {}. Completed moves are retained.\n{details}\nTo review again, retry with --request-id {request} in a terminal.",
        visible(&plan.carrier)
    );
    Ok(
        json!({"state":if interactive {"cancelled"} else {"confirmation_required"}, "suspended":false,
        "request_id":request,"node_id":plan.carrier,"web_handoff":handoff(&plan),"web_handoff_notice":notice}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fallback_requires_a_complete_affirmative_line() {
        for s in ["Y\n", "yEs\r\n"] {
            assert!(confirm(s.as_bytes(), Vec::new()).unwrap());
        }
        for s in [
            "",
            "\n",
            "n\n",
            "yes",
            "\x1byes\n",
            "y\t\n",
            "yes\rno\n",
            "yes\0\n",
        ] {
            assert!(!confirm(s.as_bytes(), Vec::new()).unwrap());
        }
        assert_eq!(
            named("Office\nYes?\x1b", "web"),
            "Office\\u{a}Yes?\\u{1b} (web)"
        );
    }
}
