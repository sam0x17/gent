//! Versioned encrypted records. Each codec maps into the same verified model.
//! Signed checkpoints, request fingerprints and user content are never renamed.
use super::{Event, Record};
use gent_crypto::Checkpoint;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser};
use serde_json::Value;
mod compact;
mod value;

pub const ZSTD_VERSION: u8 = 6;
pub const HELPERS_VERSION: u8 = 7;
pub const ADMIN_VERSION: u8 = 8;
pub const DASHBOARD_VERSION: u8 = 9;
pub const NODE_RENAME_VERSION: u8 = 10;
pub const MESSAGE_DATES_VERSION: u8 = 11;
pub const PUBLICATION_VERSION: u8 = 12;
pub const CHAT_RENAME_VERSION: u8 = 13;
pub const DASHBOARD_TIME_VERSION: u8 = 14;
pub const NODE_SUSPENSION_CAPABILITY: u8 = 15;
pub const WEB_SUSPENSION_REVIEW_CAPABILITY: u8 = 16;
// Capability 14 supports dashboard times in hosted checkpoints.
// Capability 13 advertises a separate QUIC ALPN. Ordered record versions
// remain unchanged in both directions, including after either peer rolls back.
pub const CURRENT: u8 = PUBLICATION_VERSION;
pub const INBOX_CAPABILITY: u8 = 17;
// V18 adds chat tags and colors to the replicated Inbox settings.
pub const INBOX_TAGS_CAPABILITY: u8 = 18;
// V19 adds shared tag deletion and distinct identities for reused names.
pub const INBOX_TAG_LIFETIME_CAPABILITY: u8 = 19;
// V20 carries optional avatar metadata on authenticated activity records.
pub const CHAT_PROFILE_CAPABILITY: u8 = 20;
// V21 adds per-chat, bidirectional Gent counts on activity records.
pub const CHAT_VOLUME_CAPABILITY: u8 = 21;
// V22 distinguishes deleted Inbox entries from legacy redacted placeholders.
pub const INBOX_DELETE_CAPABILITY: u8 = 22;
// V23 carries authenticated, value-free Gent Secrets cards and sealed answers.
pub const SECRET_ENTRY_CAPABILITY: u8 = 23;
// V24 replicates account profiles on native administrator links.
pub const OWNER_PROFILE_CAPABILITY: u8 = 24;
// V25 understands the signed instructions and link on a pending private request.
pub const ENTRY_PROMPT_CAPABILITY: u8 = 25;
// V26 supports reversing a read marker without changing question status.
pub const INBOX_UNREAD_CAPABILITY: u8 = 26;
// V27 replicates manual Inbox handling independently of read and answer state.
pub const INBOX_HANDLING_CAPABILITY: u8 = 27;
// V28 understands the source-authorized native chat handoff chain.
pub const CHAT_MOVE_CAPABILITY: u8 = 28;
// V29 carries collector-signed Gent Secrets message receipts.
pub const SECRET_RECEIPT_CAPABILITY: u8 = 29;
/// Independent per-message reactions, including removals.
pub const INBOX_REACTION_CAPABILITY: u8 = 30;
// V31 supports signed Shell destinations and one-viewer encrypted replies.
pub const PRIVATE_PIPE_CAPABILITY: u8 = 31;
pub const CURRENT_CAPABILITY: u8 = PRIVATE_PIPE_CAPABILITY;
pub const NEGOTIATED: &[u8] = &[
    2,
    3,
    4,
    5,
    ZSTD_VERSION,
    HELPERS_VERSION,
    ADMIN_VERSION,
    DASHBOARD_VERSION,
    NODE_RENAME_VERSION,
    MESSAGE_DATES_VERSION,
    PUBLICATION_VERSION,
    CHAT_RENAME_VERSION,
    DASHBOARD_TIME_VERSION,
    NODE_SUSPENSION_CAPABILITY,
    WEB_SUSPENSION_REVIEW_CAPABILITY,
    INBOX_CAPABILITY,
    INBOX_TAGS_CAPABILITY,
    INBOX_TAG_LIFETIME_CAPABILITY,
    CHAT_PROFILE_CAPABILITY,
    CHAT_VOLUME_CAPABILITY,
    INBOX_DELETE_CAPABILITY,
    SECRET_ENTRY_CAPABILITY,
    OWNER_PROFILE_CAPABILITY,
    ENTRY_PROMPT_CAPABILITY,
    INBOX_UNREAD_CAPABILITY,
    INBOX_HANDLING_CAPABILITY,
    CHAT_MOVE_CAPABILITY,
    SECRET_RECEIPT_CAPABILITY,
    INBOX_REACTION_CAPABILITY,
    PRIVATE_PIPE_CAPABILITY,
];

/// Older peers cannot decode new configuration edits on their ordered streams.
pub(crate) fn configuration_version(edit: &gent_protocol::ConfigurationEdit) -> u8 {
    match edit {
        gent_protocol::ConfigurationEdit::SetPermissionRule { .. } => ADMIN_VERSION,
        gent_protocol::ConfigurationEdit::RenameMember { .. } => NODE_RENAME_VERSION,
        _ => 1,
    }
}

fn check_activity_version(event: &Event, version: u8) -> Result<(), &'static str> {
    if let Event::ConversationActivity {
        timestamp,
        message_dates,
        profile,
        volume,
        ..
    } = event
        && version < MESSAGE_DATES_VERSION
        && (message_dates.is_some() || profile.is_some() || volume.is_some() || timestamp.is_none())
    {
        return Err("message dates require protocol 11");
    }
    Ok(())
}

fn check_dashboard_version(event: &Event, version: u8) -> Result<(), &'static str> {
    if let Event::Dashboard { board, html, .. } = event {
        if html.is_some() && version < PUBLICATION_VERSION {
            return Err("published HTML requires protocol 12");
        }
        if version < DASHBOARD_VERSION {
            return Err("dashboard requires protocol 9");
        }
        if let Some(board) = board {
            super::dashboard::check_encoding(board)?;
        }
    }
    Ok(())
}

fn check_configuration_version(event: &Event, version: u8) -> Result<(), String> {
    if let Event::ConfigurationRequest { edit, .. } = event {
        let required = configuration_version(edit);
        if version < required {
            return Err(format!(
                "the configuration writer must negotiate Gent protocol {required} before this administration request"
            ));
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u8,
    authority: Checkpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory: Option<Value>,
    #[serde(deserialize_with = "value::deserialize")]
    event: Value,
}

fn rename(value: &mut Value, from: &str, to: &str) -> Result<(), String> {
    let map = value.as_object_mut().ok_or("expected wire object")?;
    if map.contains_key(to) {
        return Err("conflicting wire fields".into());
    }
    let old = map
        .remove(from)
        .ok_or_else(|| format!("missing wire field {from}"))?;
    map.insert(to.into(), old);
    Ok(())
}

fn registration(value: &mut Value, encode: bool) -> Result<(), String> {
    for (old, new) in [("id", "chat_id"), ("node", "node_id")] {
        let (from, to) = if encode { (old, new) } else { (new, old) };
        rename(value, from, to)?;
    }
    Ok(())
}

fn v2(event: &mut Value, encode: bool) -> Result<(), String> {
    match event["kind"].as_str().ok_or("missing event kind")? {
        "registration" | "conversation_activity" => {
            let (from, to) = if encode {
                ("agent", "chat")
            } else {
                ("chat", "agent")
            };
            rename(event, from, to)?;
            registration(&mut event[to], encode)?;
        }
        "message" => {
            let (from, to) = if encode {
                ("sender", "sender_chat")
            } else {
                ("sender_chat", "sender")
            };
            rename(event, from, to)?;
            registration(&mut event[to], encode)?;
            for (old, new) in [
                ("sender", "sender_chat_id"),
                ("recipient", "recipient_chat_id"),
            ] {
                let (from, to) = if encode { (old, new) } else { (new, old) };
                rename(&mut event["message"], from, to)?;
            }
        }
        "directory" => {
            if let Some(chats) = event
                .get_mut("envelope")
                .and_then(|e| e.get_mut("chats"))
                .and_then(Value::as_array_mut)
            {
                for chat in chats {
                    registration(chat, encode)?;
                }
            }
            if let Some(chats) = event
                .get_mut("envelope")
                .and_then(|e| e.get_mut("result"))
                .and_then(|r| r.get_mut("chats"))
                .and_then(Value::as_array_mut)
            {
                for chat in chats {
                    registration(chat, encode)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

impl Serialize for Record {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut event = serde_json::to_value(&self.event).map_err(ser::Error::custom)?;
        check_activity_version(&self.event, self.version).map_err(ser::Error::custom)?;
        check_dashboard_version(&self.event, self.version).map_err(ser::Error::custom)?;
        check_configuration_version(&self.event, self.version).map_err(ser::Error::custom)?;
        if self.version < ADMIN_VERSION && matches!(self.event, Event::UnregisterChat { .. }) {
            return Err(ser::Error::custom(
                "the target node must negotiate Gent protocol 8 before this administration request",
            ));
        }
        if self.version < 5 && matches!(self.event, Event::Direct { .. }) {
            return Err(ser::Error::custom(
                "direct transport requires node record version 5",
            ));
        }
        if self.version < HELPERS_VERSION && matches!(self.event, Event::Direct { .. }) {
            let address = event["address"]
                .as_object_mut()
                .ok_or_else(|| ser::Error::custom("invalid direct address"))?;
            address.remove("offer");
            address.remove("registrations");
        }
        if self.version < 4 && (self.directory.is_some() || event["envelope"]["step"] == "push") {
            return Err(ser::Error::custom(
                "directory push requires node record version 4",
            ));
        }
        if self.version < 3 && matches!(self.event, Event::Directory { .. }) {
            return Err(ser::Error::custom(
                "directory reconciliation requires node record version 3",
            ));
        }
        match self.version {
            1 => {}
            2..=CURRENT => v2(&mut event, true).map_err(ser::Error::custom)?,
            _ => return Err(ser::Error::custom("unsupported node record version")),
        }
        Envelope {
            version: self.version,
            authority: self.authority.clone(),
            directory: self
                .directory
                .as_ref()
                .map(|snapshot| compact::encode(snapshot, self.version))
                .transpose()
                .map_err(ser::Error::custom)?,
            event,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut envelope = Envelope::deserialize(deserializer)?;
        if envelope.version < ADMIN_VERSION && envelope.event["kind"] == "unregister_chat" {
            return Err(de::Error::custom(
                "remote administration requires Gent protocol 8",
            ));
        }
        if envelope.version < 5 && envelope.event["kind"] == "direct" {
            return Err(de::Error::custom(
                "direct transport requires node record version 5",
            ));
        }
        if envelope.version < HELPERS_VERSION
            && envelope.event["kind"] == "direct"
            && ["offer", "registrations"]
                .iter()
                .any(|key| envelope.event["address"].get(key).is_some())
        {
            return Err(de::Error::custom(
                "helper advertisements require node record version 7",
            ));
        }
        if envelope.version < 4
            && (envelope.directory.is_some() || envelope.event["envelope"]["step"] == "push")
        {
            return Err(de::Error::custom(
                "directory push requires node record version 4",
            ));
        }
        if envelope.version < 3 && envelope.event["kind"] == "directory" {
            return Err(de::Error::custom(
                "directory reconciliation requires node record version 3",
            ));
        }
        match envelope.version {
            1 => {}
            2..=CURRENT => v2(&mut envelope.event, false).map_err(de::Error::custom)?,
            _ => return Err(de::Error::custom("unsupported node record version")),
        }
        let event: Event = serde_json::from_value(envelope.event).map_err(de::Error::custom)?;
        check_activity_version(&event, envelope.version).map_err(de::Error::custom)?;
        check_dashboard_version(&event, envelope.version).map_err(de::Error::custom)?;
        check_configuration_version(&event, envelope.version).map_err(de::Error::custom)?;
        Ok(Self {
            version: envelope.version,
            authority: envelope.authority,
            directory: envelope
                .directory
                .map(|value| compact::decode(value, envelope.version))
                .transpose()
                .map_err(de::Error::custom)?,
            event,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn message_dates_require_a_compatible_peer_and_legacy_activity_still_round_trips() {
        let mut value = json!({"version":MESSAGE_DATES_VERSION,"authority":{"revision":1,"state_hash":vec![0;32]},
            "event":{"kind":"conversation_activity","chat":{"chat_id":"c","node_id":"n","nonce":null,"legacy":null,
            "generation":1,"name":"reader","provider":"test","revoked":false},"timestamp":null,
            "message_dates":{"has_gent_messages":true,"last_gent_message_at":123}}});
        let mut record: Record = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&record).unwrap(), value);
        value["version"] = json!(NODE_RENAME_VERSION);
        record.version = NODE_RENAME_VERSION;
        assert!(serde_json::to_value(&record).is_err());
        assert!(serde_json::from_value::<Record>(value.clone()).is_err());
        value["event"]
            .as_object_mut()
            .unwrap()
            .remove("message_dates");
        value["event"]["timestamp"] = 123.into();
        let legacy: Record = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(legacy).unwrap(), value);
    }

    #[test]
    fn targeted_rename_requires_a_compatible_writer_on_the_ordered_stream() {
        let mut value = json!({"version":NODE_RENAME_VERSION,
            "authority":{"revision":1,"state_hash":vec![0;32]},
            "event":{"kind":"configuration_request","request_id":uuid::Uuid::new_v4(),
                "edit":{"op":"rename_member","node_id":uuid::Uuid::new_v4(),"name":"Studio"}}});
        let mut record: Record = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&record).unwrap(), value);
        record.version = NODE_RENAME_VERSION - 1;
        value["version"] = json!(record.version);
        assert!(serde_json::to_value(&record).is_err());
        assert!(serde_json::from_value::<Record>(value).is_err());
    }

    #[test]
    fn helper_fields_are_negotiated_without_changing_legacy_direct_addresses() {
        let address = json!({"endpoint":iroh::EndpointAddr::new(iroh::SecretKey::generate().public()),"expires_at":1234});
        let mut latest = json!({"version":7,"authority":{"revision":1,"state_hash":vec![0;32]},
            "event":{"kind":"direct","address":address}});
        let service = uuid::Uuid::new_v4().to_string();
        latest["event"]["address"]["offer"] = json!({"helper_node":service,"urls":["https://127.0.0.1:9443/"],
            "cert_der":"AQ==","generation":vec![1;32],"qad_port":9443});
        latest["event"]["address"]["registrations"] = json!([{"helper_node":service,"url":"https://127.0.0.1:9443/",
            "generation":vec![1;32],"rtt_ms":2}]);
        let mut record: Record = serde_json::from_value(latest.clone()).unwrap();
        assert_eq!(serde_json::to_value(&record).unwrap(), latest);
        for version in 1..=6 {
            let mut extended = latest.clone();
            extended["version"] = json!(version);
            assert!(serde_json::from_value::<Record>(extended).is_err());
            record.version = version;
            if version < 5 {
                assert!(serde_json::to_value(&record).is_err());
            } else {
                let legacy = serde_json::to_value(&record).unwrap();
                assert_eq!(legacy["event"]["address"], address);
                let decoded: Record = serde_json::from_value(legacy.clone()).unwrap();
                assert_eq!(serde_json::to_value(decoded).unwrap(), legacy);
            }
        }
    }

    #[test]
    fn snapshots_and_pushes_require_v4_and_round_trip_chat_fields() {
        let value = json!({"version":4,"authority":{"revision":1,"state_hash":vec![0;32]},
            "directory":{"sequence":1,"root":{"hash":vec![0;32],"count":0},"frontier":[{"prefix":"","summary":{"hash":vec![0;32],"count":0}}]},
            "event":{"kind":"directory","envelope":{"step":"push","chats":[{
                "chat_id":"chat","node_id":"node","nonce":null,"legacy":null,"generation":1,
                "name":"coordinator","provider":"test","revoked":false}]}}});
        let mut record: Record = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&record).unwrap(), value);
        for version in 1..4 {
            record.version = version;
            assert!(serde_json::to_vec(&record).is_err());
            let mut old = value.clone();
            old["version"] = json!(version);
            assert!(serde_json::from_value::<Record>(old).is_err());
        }
    }

    #[test]
    fn directory_records_require_v3_and_preserve_probe_and_chat_shapes() {
        let probe = json!({"version":3,"authority":{"revision":1,"state_hash":vec![0;32]},"event":{
            "kind":"directory","envelope":{"step":"probe","round":"00000000-0000-4000-8000-000000000001",
            "prefix":"","root":null,"summary":{"hash":vec![0;32],"count":0}}}});
        let leaves = json!({"version":3,"authority":{"revision":1,"state_hash":vec![0;32]},"event":{
            "kind":"directory","envelope":{"step":"reply","round":"00000000-0000-4000-8000-000000000001",
            "prefix":"","root":{"hash":vec![0;32],"count":1},"result":{"kind":"leaves","chats":[{
                "chat_id":"chat","node_id":"node","nonce":null,"legacy":null,"generation":1,
                "name":"coordinator","provider":"test","revoked":false}]}}}});
        for value in [probe, leaves] {
            let mut record: Record = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(&record).unwrap(), value);
            for version in [1, 2] {
                record.version = version;
                assert!(serde_json::to_value(&record).is_err());
                let mut old = value.clone();
                old["version"] = json!(version);
                assert!(serde_json::from_value::<Record>(old).is_err());
            }
        }
    }

    #[test]
    fn codecs_are_explicit_and_reject_unknown_or_mixed_shapes() {
        let legacy = json!({"version":1,"authority":{"revision":1,"state_hash":vec![0;32]},"event":{
            "kind":"registration","agent":{"id":"chat","node":"node","nonce":null,
            "legacy":null,"generation":1,"name":"an agent named agent","provider":"agent provider","revoked":false}}});
        let mut record: Record = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(&record).unwrap(), legacy);
        record.version = CURRENT;
        let current = serde_json::to_value(&record).unwrap();
        assert_eq!(current["event"]["chat"]["chat_id"], "chat");
        assert_eq!(current["event"]["chat"]["node_id"], "node");
        assert!(current["event"].get("agent").is_none());
        let mut decoded: Record = serde_json::from_value(current.clone()).unwrap();
        decoded.version = 1;
        assert_eq!(serde_json::to_value(decoded).unwrap(), legacy);
        for version in [0, CURRENT + 1, 255] {
            let mut unsupported = current.clone();
            unsupported["version"] = json!(version);
            assert!(serde_json::from_value::<Record>(unsupported).is_err());
        }
        let mut mixed = current;
        mixed["event"]["agent"] = legacy["event"]["agent"].clone();
        assert!(serde_json::from_value::<Record>(mixed).is_err());
        let mut mislabeled = legacy;
        mislabeled["version"] = json!(2);
        assert!(serde_json::from_value::<Record>(mislabeled).is_err());
        for version in 1..=CURRENT {
            let input = format!(
                r#"{{"version":{version},"authority":{{"revision":1,"state_hash":{}}},"event":{{"kind":"presence","reply":true,"reply":false,"challenge":"00000000-0000-4000-8000-000000000001"}}}}"#,
                json!(vec![0; 32])
            );
            assert!(serde_json::from_str::<Record>(&input).is_err());
        }
    }
}
