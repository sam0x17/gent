//! Display metadata and deterministic, permission-filtered name resolution.
use crate::Agent;
use serde::{Deserialize, Serialize};

/// Service credentials have their own provider identifiers. Display names,
/// including user-selected aliases such as "Gent Scheduler", can change.
pub fn service_provider(provider: &str) -> bool {
    matches!(
        provider,
        "scheduler" | "desktop" | "gent-files" | "gent-inbox" | "gent-secrets"
    )
}

/// Chat appearance is independent of the registration label and Inbox tags.
pub const CHAT_ICONS: &[&str] = &[
    "activity",
    "alarm-clock",
    "antenna",
    "app-window",
    "archive",
    "atom",
    "audio-waveform",
    "bell",
    "binary",
    "blocks",
    "book-open",
    "bot",
    "box",
    "brain-circuit",
    "briefcase-business",
    "bug",
    "calendar",
    "camera",
    "chart-candlestick",
    "chart-line",
    "chart-no-axes-combined",
    "circuit-board",
    "clipboard-list",
    "clock",
    "cloud",
    "code",
    "compass",
    "cpu",
    "database",
    "diamond",
    "eye",
    "feather",
    "file-code",
    "fish",
    "flag",
    "flame",
    "flask-conical",
    "folder-code",
    "gauge",
    "git-branch",
    "git-merge",
    "globe",
    "graduation-cap",
    "hard-drive",
    "hash",
    "headphones",
    "heart-pulse",
    "hexagon",
    "inbox",
    "key-round",
    "laptop",
    "layers",
    "layout-dashboard",
    "layout-grid",
    "lightbulb",
    "lock",
    "mail",
    "map",
    "message-square",
    "messages-square",
    "microscope",
    "monitor",
    "moon",
    "mountain",
    "music",
    "network",
    "orbit",
    "package-check",
    "palette",
    "pencil",
    "pin",
    "plane",
    "puzzle",
    "radar",
    "radio",
    "rocket",
    "satellite",
    "scan-search",
    "search",
    "server",
    "settings",
    "shield-check",
    "ship",
    "sparkles",
    "star",
    "sun",
    "telescope",
    "terminal",
    "timer",
    "triangle-alert",
    "trophy",
    "users",
    "wallet",
    "workflow",
    "wrench",
    "zap",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appearance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Counts of accepted Gent messages from either direction, with rolling
/// windows. No native transcript data, file sizes or message IDs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageVolume {
    pub latest: i64,
    pub day: u64,
    pub week: u64,
    pub month: u64,
    pub total: u64,
}

/// Most recent messages with known dates, independent of directory presence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageDates {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_gent_messages: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_gent_message_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_native_message_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RenameRequest {
    pub request_id: uuid::Uuid,
    pub name: String,
    pub expected_generation: u64,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The logical node in the signed directory, independent of the model provider
/// or the machine currently carrying a web connector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Native,
    WebConnector,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    #[serde(flatten)]
    pub agent: Agent,
    #[serde(flatten)]
    pub appearance: Appearance,
    #[serde(default)]
    pub node_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_kind: Option<NodeKind>,
    #[serde(default)]
    pub last_activity_at: Option<i64>,
    #[serde(default)]
    pub retired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_rename: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rename_request: Option<RenameRequest>,
    #[serde(flatten)]
    pub message_dates: MessageDates,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gent_volume: Option<MessageVolume>,
}

#[derive(Serialize)]
pub struct Resolution {
    pub status: &'static str,
    pub reason: &'static str,
    pub selected: Option<Entry>,
    pub candidates: Vec<Entry>,
}

pub fn resolve(
    entries: Vec<Entry>,
    name: &str,
    node: Option<&str>,
    provider: Option<&str>,
) -> Resolution {
    let equal = |a: &str, b: &str| a.trim().to_lowercase() == b.trim().to_lowercase();
    let explicit_id = uuid::Uuid::parse_str(name).is_ok();
    let mut candidates: Vec<_> = entries
        .into_iter()
        .filter(|entry| {
            !entry.agent.revoked
                && !service_provider(&entry.agent.provider)
                && !entry.retired
                && (entry.agent.id == name || (!explicit_id && equal(&entry.agent.name, name)))
                && node.is_none_or(|node| {
                    entry.agent.node_id == node
                        || entry
                            .node_name
                            .as_deref()
                            .is_some_and(|label| equal(label, node))
                })
                && provider.is_none_or(|provider| equal(&entry.agent.provider, provider))
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.last_activity_at
            .cmp(&a.last_activity_at)
            .then_with(|| a.agent.id.cmp(&b.agent.id))
    });
    let (status, reason) = match candidates.as_slice() {
        [] => ("unavailable", "no_visible_exact_match"),
        [_] => ("selected", "unique_exact_match"),
        // A native chat and its web namesake have separate inboxes and file
        // permissions. Activity alone must never choose between those routes.
        [first, rest @ ..] if rest.iter().any(|e| e.node_kind != first.node_kind) => {
            ("ambiguous", "multiple_node_kinds")
        }
        [first, second, ..]
            if candidates
                .iter()
                .all(|entry| entry.last_activity_at.is_some())
                && first.last_activity_at > second.last_activity_at =>
        {
            ("selected", "most_recent_activity")
        }
        _ => ("ambiguous", "activity_unknown_or_tied"),
    };
    let selected = (status == "selected").then(|| candidates[0].clone());
    Resolution {
        status,
        reason,
        selected,
        candidates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(id: &str, activity: Option<i64>) -> Entry {
        Entry {
            agent: Agent {
                id: id.into(),
                node_id: id.into(),
                name: "rtao".into(),
                provider: "codex".into(),
                last_seen: 999999,
                revoked: false,
            },
            node_name: Some(id.into()),
            node_kind: Some(NodeKind::Native),
            last_activity_at: activity,
            retired: false,
            registration_generation: None,
            can_rename: false,
            rename_request: None,
            gent_volume: None,
            appearance: Default::default(),
            message_dates: MessageDates::default(),
        }
    }
    #[test]
    fn mixed_routes_require_a_choice_only_among_visible_active_matches() {
        let native = entry("desktop", Some(100));
        let mut web = entry("connector", Some(200));
        web.node_kind = Some(NodeKind::WebConnector);
        let entries = vec![native.clone(), web.clone()];
        let both = resolve(entries.clone(), "rtao", None, Some("codex"));
        assert_eq!(both.status, "ambiguous");
        assert_eq!(both.reason, "multiple_node_kinds");
        assert!(both.selected.is_none());
        assert_eq!(both.candidates.len(), 2);
        for node in ["desktop", "connector"] {
            let selected = resolve(entries.clone(), "rtao", Some(node), None);
            assert_eq!(selected.selected.unwrap().agent.id, node);
        }
        web.agent.revoked = true;
        let only = resolve(vec![native, web], "rtao", None, None);
        assert_eq!(only.selected.unwrap().agent.id, "desktop");
        assert_eq!(only.candidates.len(), 1);
    }

    #[test]
    fn duplicate_names_use_conversation_activity_and_keep_unknowns_ambiguous() {
        let entries = vec![entry("older", Some(100)), entry("newer", Some(200))];
        assert_eq!(
            resolve(entries.clone(), "RTAO", None, None)
                .selected
                .unwrap()
                .agent
                .id,
            "newer"
        );
        assert_eq!(
            resolve(entries.clone(), "rtao", Some("older"), None)
                .selected
                .unwrap()
                .agent
                .id,
            "older"
        );
        assert_eq!(
            resolve(entries.clone(), "rta", None, None).status,
            "unavailable"
        );
        assert_eq!(
            resolve(entries, "rtao", None, Some("claude-code")).status,
            "unavailable"
        );
        assert_eq!(
            resolve(
                vec![entry("a", Some(100)), entry("b", None)],
                "rtao",
                None,
                None
            )
            .status,
            "ambiguous"
        );
        assert_eq!(
            resolve(
                vec![entry("a", Some(100)), entry("b", Some(100))],
                "rtao",
                None,
                None
            )
            .status,
            "ambiguous"
        );
        let mut retired = entry("retired", Some(999));
        retired.retired = true;
        assert_eq!(
            resolve(vec![entry("active", None), retired], "rtao", None, None)
                .selected
                .unwrap()
                .agent
                .id,
            "active"
        );
    }
}
