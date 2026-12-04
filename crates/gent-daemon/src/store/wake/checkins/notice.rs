//! Plaintext rendered from the local transfer journal. Paths, payloads and
//! credentials never enter a native host prompt.
use super::*;

pub(super) struct Notice {
    pub event: i64,
    pub transfer: String,
    pub chat: String,
    pub direction: String,
    name: String,
    state: String,
    bytes: String,
    size: String,
    pub created: i64,
    pub progress: bool,
    pub heartbeat: bool,
}

impl Notice {
    pub(super) fn next(db: &Connection, now: i64) -> Result<Option<Self>> {
        Ok(db.prepare_cached(
            "SELECT e.event_id,e.message_id,e.local_chat,e.direction,e.name,e.state,
                e.transferred_bytes,e.size_bytes,e.created_at,e.progress,e.heartbeat
             FROM direct_file_checkins e LEFT JOIN direct_file_checkin_retries r ON r.transfer_id=e.message_id
             WHERE e.created_at<=?1 AND (r.retry_at IS NULL OR r.retry_at<=?1)
             ORDER BY e.event_id LIMIT 1",
        )?.query_row([now], |r| Ok(Self {
            event: r.get(0)?, transfer: r.get(1)?, chat: r.get(2)?, direction: r.get(3)?,
            name: r.get(4)?, state: r.get(5)?, bytes: r.get(6)?, size: r.get(7)?,
            created: r.get(8)?, progress: r.get(9)?, heartbeat: r.get(10)?,
        })).optional()?)
    }

    pub(super) fn text(&self) -> Result<String> {
        let bytes: u64 = self.bytes.parse()?;
        let size: u64 = self.size.parse()?;
        ensure!(bytes <= size, "invalid transfer checkpoint");
        let percent = (u128::from(bytes) * 100)
            .checked_div(u128::from(size))
            .unwrap_or(if self.state == "complete" { 100 } else { 0 });
        let cells = (percent / 10) as usize;
        let detail = match self.state.as_str() {
            "offered" => "Waiting for acceptance.",
            "accepted" | "transferring" if bytes == size => {
                if self.direction == "send" {
                    "Awaiting completion receipt."
                } else {
                    "Awaiting verification."
                }
            }
            "accepted" if bytes == 0 => "Waiting for first byte.",
            _ => "",
        };
        let mut text = format!(
            "Gent file transfer\nTransfer ID: {}\nState: {}\nDirection: {}\nFile: {}\nProgress: [{}{}] {}% ({bytes}/{size} bytes)",
            self.transfer,
            self.state,
            self.direction,
            self.name,
            "#".repeat(cells),
            ".".repeat(10 - cells),
            percent,
        );
        if !detail.is_empty() {
            text.push('\n');
            text.push_str(detail);
        }
        text.push_str("\nStatus notification. No reply is needed.");
        Ok(text)
    }
}
