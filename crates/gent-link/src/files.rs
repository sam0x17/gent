use serde_json::Value;

pub fn print_transport(value: &Value) {
    if let Some(dry_run) = value["dry_run"].as_bool() {
        println!(
            "{} {} duplicate ciphertext copies ({} bytes), {} accepted digests, and {} wire receipts.",
            if dry_run {
                "Would compact"
            } else {
                "Compacted"
            },
            value["duplicate_copies_compacted"],
            value["duplicate_bytes_removed"],
            value["accepted_digests_removed"],
            value["wire_receipts_removed"]
        );
        println!(
            "Confirmed packet bodies retired: {} ({} bytes). Full configuration records compacted: {} ({} bytes).",
            value["retained_packets_removed"],
            value["retained_packet_bytes_removed"],
            value["authority_records_compacted"],
            value["authority_bytes_removed"]
        );
        println!(
            "Confirmed transport retry records removed: {}.",
            value["transport_requests_removed"]
        );
        println!(
            "Repeat cleanup while a batch reaches its limit; pending sends and joins keep required history."
        );
    } else {
        for purpose in ["data", "configuration"] {
            let usage = &value["outgoing"][purpose];
            println!(
                "{purpose} retry records: {} / {} ({} daemon allocations).",
                usage["retry_records"],
                usage["max_retry_records"],
                usage["allocated_retry_records"]
            );
            println!(
                "{purpose}: {} / {} packets; {} / {} packet bytes.",
                usage["packets"],
                usage["max_packets"],
                usage["packet_bytes"],
                usage["max_packet_bytes"]
            );
        }
        println!(
            "Duplicate ciphertext: {} copies ({} bytes). Replay evidence due: {} digests, {} receipts.",
            value["duplicate_copies"],
            value["duplicate_bytes"],
            value["accepted_digests_due"],
            value["wire_receipts_due"]
        );
        println!(
            "Recent replay evidence: {} positions per stream plus its origin.",
            value["recent_packets_per_stream"]
        );
        println!(
            "Receiver checkpoints: {}; retired packet tombstones: {}.",
            value["confirmed_streams"], value["retired_packet_tombstones"]
        );
        let authority = &value["authority_history"];
        println!(
            "Signed configurations: {} / {} full records; {} / {} bytes. Accepted digests: {}.",
            authority["full_records"],
            authority["max_records"],
            authority["full_record_bytes"],
            authority["max_record_bytes"],
            authority["accepted_digests"]
        );
        println!(
            "Accepted revisions: {} / {}, including {} legacy digest reservations. Verification digests remain retained.",
            authority["accepted_revisions"],
            authority["max_accepted_revisions"],
            authority["legacy_digest_reservations"]
        );
        println!(
            "Configuration records due for compaction: {}; pending join pins: {}.",
            authority["full_records_due"], authority["pending_join_pins"]
        );
        println!(
            "Unconfirmed packets remain for offline peers. Verified checkpoints release confirmed packet capacity."
        );
        println!(
            "Legacy retries count against admission limits. Raw groups, plaintext, and total database size have separate retention needs."
        );
    }
}

pub fn print_history(value: &Value) {
    if value.get("historical_imports").is_some() || value.get("import_id").is_some() {
        println!(
            "{}",
            serde_json::to_string_pretty(value).expect("history result serializes")
        );
    } else if let Some(dry_run) = value["dry_run"].as_bool() {
        println!(
            "{} {} exchanges, {} messages ({} payload bytes), {} import retries, and {} relay attachments.",
            if dry_run { "Would retire" } else { "Retired" },
            value["exchanges_removed"],
            value["messages_removed"],
            value["payload_bytes_removed"],
            value["import_retries_removed"],
            value["relay_attachments_removed"]
        );
        println!(
            "Outbound events retained for cancellation: {}; migration-deferred exchanges: {}; more due: {}.",
            value["outbound_events_cancelled"],
            value["legacy_exchanges_deferred"],
            value["more_exchanges_due"]
        );
        println!(
            "Sent node-event retry records removed: {}.",
            value["sent_event_retries_removed"]
        );
        let edits = &value["configuration_edits"];
        println!(
            "Configuration edits {}: {} ({} body bytes removed); legacy bodies remaining: {}. Retry records retained.",
            if dry_run { "to compact" } else { "compacted" },
            edits["records_compacted"],
            edits["body_bytes_removed"],
            edits["more_due"]
        );
        let mesh = &value["mesh_jobs"];
        println!(
            "Peer setup jobs {}: {} ({} body bytes removed); completed bodies remaining: {}. Retry records retained.",
            if dry_run { "to compact" } else { "compacted" },
            mesh["records_compacted"],
            mesh["body_bytes_removed"],
            mesh["more_due"]
        );
    } else {
        println!(
            "Gent messages: {} / {}; payload bytes: {} / {}.",
            value["messages"],
            value["limits"]["messages"],
            value["message_payload_bytes"],
            value["limits"]["message_payload_bytes"]
        );
        println!(
            "Exchanges: {}; expired exchanges due: {}. Import retries: {} / {}; relay attachments: {}.",
            value["exchanges"],
            value["expired_exchanges_due"],
            value["import_retry_records"],
            value["limits"]["import_retry_records"],
            value["relay_attachments"]
        );
        println!(
            "Queued events: {} ({} bytes), including {} cancellations.",
            value["queued_events"], value["queued_event_bytes"], value["queued_cancellations"]
        );
        let network = &value["network"];
        for class in ["data", "control"] {
            let usage = &network["traffic"][class];
            println!(
                "{class} node queue: {} / {} events; {} / {} bytes; {} / {} retry slots.",
                usage["queued_events"],
                usage["max_queued_events"],
                usage["queued_bytes"],
                usage["max_queued_bytes"],
                usage["retry_slots"],
                usage["max_retry_slots"]
            );
            if let (Some(used), Some(limit)) = (
                usage["retry_slots"].as_u64(),
                usage["activity_retry_limit"].as_u64(),
            ) && used >= limit
            {
                println!(
                    "Chat activity updates are deferred at {limit} control retry slots. Presence and setup can use the remaining slots."
                );
            }
        }
        println!(
            "Sent event retries: {} ({} legacy, {} due). Registration generation records: {} / {}.",
            network["sent_retries"],
            network["legacy_sent_retries"],
            network["sent_retries_due"],
            network["announcement_watermarks"],
            network["max_announcement_watermarks"]
        );
        if let Some(lru) = value.get("automatic_lru") {
            println!(
                "Automatic cleanup starts at {} messages or {} MiB. Least recently used eligible exchanges go first.",
                lru["maintenance_messages"],
                lru["maintenance_bytes"].as_u64().unwrap_or_default() / (1024 * 1024)
            );
            println!(
                "Messages retired under pressure: {}. Incoming messages refused at capacity: {}.",
                lru["messages_retired"], lru["incoming_rejected"]
            );
            if lru["near_capacity"] == true {
                println!(
                    "Near capacity. Live exchanges and request IDs that still need retry protection stay in history."
                );
            }
        }
        println!(
            "Normal message retention: seven days after expiry. New request IDs: UUIDv7, first use within 24 hours."
        );
        let recovered = &value["recovered"];
        println!(
            "Historical imports: {} / {} ({} retired); {} / {} messages; {} / {} bytes.",
            recovered["imports"],
            recovered["max_imports"],
            recovered["retired"],
            recovered["messages"],
            recovered["max_messages"],
            recovered["bytes"],
            recovered["max_bytes"]
        );
        println!(
            "History provenance: {} / {} bytes.",
            recovered["metadata_bytes"], recovered["max_metadata_bytes"],
        );
        let edits = &value["configuration_edits"];
        println!(
            "Configuration edit retries: {} / {}; reserved bytes: {} / {}; pending results: {}; legacy bodies: {}.",
            edits["records"],
            edits["max_records"],
            edits["reserved_bytes"],
            edits["max_reserved_bytes"],
            edits["pending"],
            edits["legacy_records"]
        );
        let mesh = &value["mesh_jobs"];
        println!(
            "Peer setup jobs: {} / {}; pending: {} / {}; reserved bytes: {} / {}; completed bodies: {}.",
            mesh["records"],
            mesh["max_records"],
            mesh["pending"],
            mesh["max_pending"],
            mesh["reserved_bytes"],
            mesh["max_reserved_bytes"],
            mesh["completed_bodies_due"]
        );
        println!(
            "Encrypted streams, signed authority history, and provider histories are separate. Preview: gent history clean --dry-run"
        );
    }
}

pub fn print_report(value: &Value) {
    if let Some(dry_run) = value["dry_run"].as_bool() {
        println!(
            "{} {} expired encrypted objects and {} handoff copies ({} plaintext bytes).",
            if dry_run { "Would remove" } else { "Removed" },
            value["expired_objects"],
            value["handoffs_removed"],
            value["plaintext_bytes_removed"]
        );
        println!(
            "Missing copies: {}; changed copies preserved: {}; blocked: {}.",
            value["handoffs_missing"], value["handoffs_preserved"], value["handoffs_blocked"]
        );
        if let Some(count) = value["handoffs_serving_direct_transfers"]
            .as_u64()
            .filter(|n| *n > 0)
        {
            println!("Deferred cleanup of {count} source files used by direct transfers.");
        }
        println!(
            "More copies due: {}. Run gent files status for details.",
            value["more_due"]
        );
        let exports = &value["exports"];
        println!(
            "Interrupted exports: {} removed, {} missing, {} preserved, {} blocked; more due: {}.",
            exports["removed"],
            exports["missing"],
            exports["preserved"],
            exports["blocked"],
            exports["more_due"]
        );
    } else {
        let objects = &value["objects"];
        let handoffs = &value["handoffs"];
        println!(
            "Encrypted objects: {} / {}; reserved bytes: {} / {}.",
            objects["count"],
            objects["max_count"],
            objects["reserved_bytes"],
            objects["max_reserved_bytes"]
        );
        println!(
            "Stored ciphertext: {} bytes; complete objects: {}; expired: {}.",
            value["ciphertext_chunks"]["stored_bytes"], objects["complete"], objects["expired"]
        );
        let direct = &value["direct_transfers"];
        if let Some(rows) = direct["active"].as_array().filter(|rows| !rows.is_empty()) {
            println!(
                "Direct file transfers (showing {} of {})",
                rows.len(),
                direct["active_count"]
            );
            for row in rows {
                println!(
                    "  {}  {}  {}  {} / {} bytes",
                    row["message_id"].as_str().unwrap_or_default(),
                    row["direction"].as_str().unwrap_or_default(),
                    row["state"].as_str().unwrap_or_default(),
                    row["transferred_bytes"],
                    row["size_bytes"],
                );
            }
        }
        println!(
            "Tracked handoff copies: {} ({} bytes when recorded); expired: {}.",
            handoffs["tracked_copies"], handoffs["recorded_bytes"], handoffs["expired"]
        );
        println!(
            "Changed copies preserved: {}; cleanup blocked: {}.",
            handoffs["preserved"], handoffs["blocked"]
        );
        println!(
            "Plaintext reservations: {} / {} copies; {} / {} bytes, including pending exports.",
            handoffs["reserved_copies"],
            handoffs["max_copies"],
            handoffs["reserved_bytes"],
            handoffs["max_bytes"]
        );
        println!(
            "Pending exports: {} ({} reserved bytes).",
            value["exports"]["pending"], value["exports"]["reserved_bytes"]
        );
        if let Some(exports) = value["exports"]["attention"].as_array() {
            for item in exports {
                println!(
                    "  {}: {}; temporary: {}; cleanup recovery: {}; verified: {}.",
                    item["outcome"],
                    item["path"],
                    item["temporary_path"],
                    item["recovery_path"],
                    item["ready"]
                );
                if !item["reason"].is_null() {
                    println!("    {}", item["reason"]);
                }
            }
            if !exports.is_empty() {
                println!(
                    "Retry exports while the source is accessible. Changed or unverified copies stay reserved until resolved."
                );
            }
        }
        if let Some(attention) = value["attention"].as_array() {
            for item in attention {
                // JSON quoting escapes control characters in a user-selected home path.
                println!(
                    "  {}: {}; recovery path if present: {}",
                    item["outcome"], item["path"], item["recovery_path"]
                );
                if !item["reason"].is_null() {
                    println!("    {}", item["reason"]);
                }
            }
        }
        println!(
            "Endpoint database: {} / {} bytes, {} reusable (configured limit: {}).",
            value["database"]["logical_bytes"],
            value["database"]["max_bytes"],
            value["database"]["reusable_bytes"],
            value["database"]["configured_max_bytes"]
        );
        println!("Rollback journal and temporary/handoff files need additional disk space.");
        if value["database"]["oversized"] == true {
            println!(
                "Legacy database exceeds the configured limit; existing pages remain usable, further growth is blocked."
            );
        }
        println!(
            "Retained messages: {}; import retry records: {}.",
            value["retained_messages"], value["retained_import_retries"]
        );
        println!(
            "Untracked files and host edits are not measured. Preview cleanup: gent files clean --dry-run"
        );
    }
}
