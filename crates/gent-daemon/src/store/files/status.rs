//! Ordinary attachment progress observed by the daemon serving this chat.
use super::*;
use crate::file_objects::Status;

#[cfg(test)]
mod tests;

// Only staging a sealed file or checking the whole received file marks it complete.
fn local_verified(status: &Status, total: u32) -> bool {
    status.complete && status.chunks_present == total
}

impl StoreSession<'_> {
    /// Called for the authorized sender of a live message. Use the new IDs
    /// sealed for this message, in the order the recipient sees in the inbox.
    pub(in crate::store) fn outgoing_attachment_status(
        &self,
        message: &Message,
    ) -> Result<Vec<Value>> {
        let recipient = self.get_agent(&message.recipient)?;
        let relay = !self.local_node(&recipient.node_id)
            || self.portable_here(&recipient.node_id)?
            || self.portable_here(&self.get_agent(&message.sender)?.node_id)?;
        let objects = self.objects()?;
        let mut bound = self
            .db
            .prepare_cached("SELECT 1 FROM agent_files WHERE object_id=?1 AND message=?2")?;
        let mut attachments = Vec::new();
        for file in &message.attachments {
            // A message can outlive its local object. Keep the message status
            // usable without exposing a missing, expired or unrelated grant.
            if !bound.exists(params![file.id, message.id])? {
                continue;
            }
            let Ok(grant) = objects.grant(&file.id) else {
                continue;
            };
            if grant.descriptor() != file {
                continue;
            }
            let status = objects.status(&file.id)?;
            let total = grant.chunk_count();
            let mut item = json!(file);
            item["local_verified"] = local_verified(&status, total).into();
            item["chunks_present"] = status.chunks_present.into();
            item["chunks_total"] = total.into();
            item["relay_chunks_uploaded"] = json!(relay.then_some(status.chunks_uploaded));
            // Neither a relay snapshot nor a message acknowledgment is a file receipt.
            item["recipient_verification"] = "unknown".into();
            attachments.push(item);
        }
        Ok(attachments)
    }

    pub(in crate::store) fn file_status(&self, who: &Agent, id: &str) -> Result<Value> {
        let grant = self.accessible_file(who, id)?;
        let status = self.objects()?.status(id)?;
        let total = grant.chunk_count();
        let verified = local_verified(&status, total);
        let detail = if verified {
            "The Gent daemon serving this chat has verified the complete file. Use gent_file_read or, for supported images, gent_file_view.".to_owned()
        } else {
            format!(
                "The Gent daemon serving this chat has {} of {total} chunks. Recheck gent_file_status with the same file ID. Wait for ready before reading, viewing, or exporting.",
                status.chunks_present
            )
        };
        Ok(json!({
            "file": grant.descriptor(),
            "state": if verified { "ready" } else { "pending" },
            "chunks_present": status.chunks_present,
            "chunks_total": total,
            "chunks_missing": total.saturating_sub(status.chunks_present),
            "expires_at": status.expires_at,
            "byte_location": if status.chunks_present == 0 { "none_local" } else { "local_daemon" },
            "local_verified": verified,
            "detail": detail,
        }))
    }
}
