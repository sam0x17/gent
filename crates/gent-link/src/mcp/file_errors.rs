use serde_json::{Map, Value};

pub(super) fn can_suggest_offer(
    native_stdio: bool,
    operation: &str,
    arguments: Option<&Map<String, Value>>,
) -> bool {
    if !native_stdio {
        return false;
    }
    match operation {
        "file_import" | "file_import_host" => true,
        "send"
        | "send_non_blocking"
        | "reply"
        | "relay_send"
        | "relay_send_non_blocking"
        | "relay_respond" => arguments.is_some_and(|args| {
            ["files", "file_ids"].iter().any(|key| {
                args.get(*key)
                    .and_then(Value::as_array)
                    .is_some_and(|files| !files.is_empty())
            })
        }),
        _ => false,
    }
}

pub(super) fn message(error: &anyhow::Error, offer_hint: bool) -> String {
    if offer_hint
        && error.chain().any(|cause| {
            matches!(
                cause.to_string().as_str(),
                "file storage quota exhausted"
                    | "file exceeds 32 MiB"
                    | "native image is empty or exceeds 32 MiB"
            )
        })
    {
        return format!(
            "{error:#}. To transfer the original file to another native node, place it in the import_directory from gent_file_paths and call gent_file_offer with its local basename. The node owner can inspect storage with gent files status."
        );
    }
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_attachment_quota_failures_keep_the_error_and_offer_a_direct_transfer() {
        let quota = anyhow::anyhow!("file storage quota exhausted");
        let arguments = json!({"file_ids":["example-id"]});
        for op in [
            "send",
            "send_non_blocking",
            "reply",
            "relay_send",
            "relay_send_non_blocking",
            "relay_respond",
            "file_import",
            "file_import_host",
        ] {
            assert!(can_suggest_offer(true, op, arguments.as_object()));
            assert!(!can_suggest_offer(false, op, arguments.as_object()));
        }
        let inline = json!({"files":[{"name":"image.png"}]});
        assert!(can_suggest_offer(true, "send", inline.as_object()));
        let empty = json!({"files":[], "file_ids":[]});
        assert!(!can_suggest_offer(true, "send", empty.as_object()));
        assert!(!can_suggest_offer(
            true,
            "file_status",
            arguments.as_object()
        ));
        let hint = message(&quota, true);
        assert!(
            hint.starts_with("file storage quota exhausted") && hint.contains("gent_file_offer")
        );
        assert_eq!(message(&quota, false), quota.to_string());
        assert_eq!(
            message(&anyhow::anyhow!("permission denied"), true),
            "permission denied"
        );
    }
}
