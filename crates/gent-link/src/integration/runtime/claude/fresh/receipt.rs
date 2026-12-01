//! A background handle proves process creation. Confirm the child's first
//! actual native user turn before recording the occurrence as started.
use super::*;
use serde::Deserialize;
use std::io::Read;

#[derive(Deserialize)]
#[serde(tag = "type")]
enum Row {
    #[serde(rename = "user", rename_all = "camelCase")]
    User {
        session_id: String,
        cwd: PathBuf,
        is_sidechain: bool,
        parent_uuid: Option<String>,
        turn_position: Position,
        message: Message,
    },
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Position {
    prompt_index: u64,
}
#[derive(Deserialize)]
struct Message {
    role: String,
    content: Value,
}

fn observed(path: &Path, id: &str, cwd: &Path, input: &str) -> Result<bool> {
    const LIMIT: u64 = 1024 * 1024;
    let file = crate::integration::naming::open_metadata(path)?;
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes)?;
    let mut lines = bytes.split(|b| *b == b'\n');
    lines.next_back();
    for line in lines {
        if let Row::User {
            session_id,
            cwd: work,
            is_sidechain,
            parent_uuid,
            turn_position,
            message,
        } = serde_json::from_slice(line)
            .map_err(|_| anyhow::anyhow!("unsupported native child receipt"))?
        {
            ensure!(
                session_id == id
                    && work == cwd
                    && !is_sidechain
                    && parent_uuid.is_none()
                    && turn_position.prompt_index == 1
                    && message.role == "user"
                    && message.content == input,
                "native child first input unconfirmed"
            );
            return Ok(true);
        }
    }
    ensure!(
        bytes.len() < LIMIT as usize,
        "native first turn outside inspection limit"
    );
    Ok(false)
}
pub(super) async fn confirm(profile: &Path, id: &str, cwd: &Path, input: &str) -> Result<()> {
    let projects = profile.join("projects");
    let filename = format!("{id}.jsonl");
    let mut path = None;
    for _ in 0..32 {
        if path.is_none() {
            path = policy::history(&projects, &filename)?;
        }
        if let Some(path) = &path
            && observed(path, id, cwd, input)?
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    anyhow::bail!("native Claude first input unconfirmed")
}
