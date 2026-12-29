//! Quip publishes a stable usage line for hosts. Probe the resolved CLI on
//! each scheduled submission so an in-place upgrade or rollback takes effect
//! without restarting Gent. Never probe with a real delivery or its body.
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const HELP_LIMIT: u64 = 32 * 1024;

pub(super) async fn scheduled_wake(binary: &Path) -> bool {
    matches!(
        timeout(Duration::from_secs(1), probe(binary)).await,
        Ok(Ok(true))
    )
}

async fn probe(binary: &Path) -> std::io::Result<bool> {
    let mut child = Command::new(binary)
        .env_clear()
        .current_dir("/")
        .args(["deliver", "--help"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .expect("piped stdout")
        .take(HELP_LIMIT + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > HELP_LIMIT || !child.wait().await?.success() {
        return Ok(false);
    }
    Ok(std::str::from_utf8(&bytes).is_ok_and(|help| {
        help.lines().any(|line| {
            line.trim()
                .strip_prefix("Usage: quip deliver ")
                .is_some_and(|args| {
                    args.split_ascii_whitespace()
                        .any(|flag| flag == "[--scheduled-wake]")
                })
        })
    }))
}
