//! Read-only transport progress for the local owner; never claims peer delivery.
use super::*;

impl Store {
    pub(super) fn synchronization_status(&self) -> Result<Value> {
        let state = self.identity.state(&self.db)?;
        let timestamp = requests::diagnostic_clock(&self.db, now())?;
        let mut queued = 0u64;
        let mut transports = Vec::new();
        let mut repairs = Vec::new();
        let mut replaced = std::collections::HashMap::new();
        let mut recovery_queue = 0u64;
        let mut query = self.db.prepare(
            "SELECT l.peer,l.peer_key,(SELECT COUNT(*) FROM network_events e WHERE e.peer=l.peer),
                    l.incoming,l.outgoing,i.detected_at,m.peer IS NOT NULL,s.due,
                    EXISTS(SELECT 1 FROM link_repair_ancestry a WHERE a.peer=l.peer
                      AND a.successor_out=l.outgoing AND a.successor_in=l.incoming)
             FROM network_links l
             LEFT JOIN current_data_link_incidents i ON i.peer=l.peer
             LEFT JOIN pending_mesh_repairs m ON m.peer=l.peer
             LEFT JOIN link_repair_schedule s ON s.peer=l.peer ORDER BY l.peer",
        )?;
        for row in query.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, u64>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, Vec<u8>>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, bool>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, bool>(8)?,
            ))
        })? {
            let (peer, key, count, incoming, outgoing, incident, rebuilding, due, rejoined) = row?;
            let key: gent_crypto::PublicKey =
                key.as_slice().try_into().context("invalid peer key")?;
            if !state.transport_host(&peer).is_ok_and(|host| host == peer) {
                continue;
            }
            if let Some(member) = state.state().nodes.get(&peer)
                && member.signing_key == key
            {
                let mut observation = self
                    .sync_health
                    .peer_transport(&peer, Some((&incoming, &outgoing)));
                if !observation["last"].is_null() {
                    observation["carrier_name"] = json!(member.name);
                    transports.push(observation);
                }
            }
            if state.authorize_node(&peer, &key, timestamp as u64).is_ok() {
                queued = queued.saturating_add(count);
                if !state.may_exchange_data(&peer) {
                    continue;
                }
                if incident.is_some() || rebuilding {
                    recovery_queue = recovery_queue.saturating_add(count);
                    repairs.push(json!({
                        "carrier_id":peer,
                        "carrier_name":state.state().nodes[&peer].name,
                        "detected_at":incident,
                        "state":if rebuilding { "rebuilding" } else { "negotiating" },
                        "next_retry_at":due.filter(|at| !rebuilding && *at > timestamp),
                    }));
                } else if rejoined {
                    replaced.insert(peer, count);
                }
            }
        }
        let mut value = self.sync_health.status(
            self.config.relay.is_some(),
            state.require_fresh(timestamp as u64).is_ok(),
            queued,
        );
        for repair in &mut repairs {
            if repair["state"] == "negotiating" && value["wss_traffic"]["repair_channel"] != true {
                repair["state"] = json!("waiting_for_channel");
            }
        }
        value["peer_transports"] = json!(transports);
        value["directory"] = self
            .network_session(&self.db, state)
            .directory_sync_status()?;
        // Cutover resets only this peer's directory state. The first verified
        // comparison ends recovery even if later traffic changes the tree.
        let mut comparing = 0usize;
        for peer in value["directory"]["peers"].as_array().into_iter().flatten() {
            if let Some(count) = peer["node_id"].as_str().and_then(|id| replaced.get(id))
                && peer["verified_at"].is_null()
                && peer["state"] != "matched"
            {
                comparing += 1;
                recovery_queue = recovery_queue.saturating_add(*count);
            }
        }
        if (!repairs.is_empty() || comparing > 0) && value["state"] == "idle" {
            value["state"] = json!("syncing");
        }
        let count = |stage: &str| repairs.iter().filter(|r| r["state"] == stage).count();
        value["recovery"] = if repairs.is_empty() && comparing == 0 {
            Value::Null
        } else {
            json!({
              "waiting_for_channel":count("waiting_for_channel"),
              "negotiating":count("negotiating"), "rebuilding":count("rebuilding"),
              "checking_directories":comparing, "records_waiting_to_send":recovery_queue,
            })
        };
        value["link_repairs"] = Value::Array(repairs);
        Ok(value)
    }
}
