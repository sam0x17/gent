//! Read only complete native metadata rows, bounded independently of transcript size.
use anyhow::{Result, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

pub(crate) fn latest<T: DeserializeOwned, U>(
    file: &mut File,
    kinds: &[&str],
    select: impl Fn(T) -> Result<Option<U>>,
) -> Result<Option<U>> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let before = file.metadata()?;
    let size = before.len();
    let start = size.saturating_sub(LIMIT);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    (&mut *file).take(size - start).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == size - start && (size == 0 || bytes.ends_with(b"\n")),
        "native policy record incomplete"
    );
    let after = file.metadata()?;
    ensure!(
        size == after.len() && before.modified()? == after.modified()?,
        "native metadata changed during inspection"
    );
    let mut lines = bytes
        .strip_suffix(b"\n")
        .unwrap_or(&bytes)
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty());
    if start != 0 {
        lines.next();
    }
    for line in lines.rev() {
        #[derive(Deserialize)]
        struct Kind<'a> {
            r#type: &'a str,
        }
        let kind: Kind = serde_json::from_slice(line)
            .map_err(|_| anyhow::anyhow!("invalid native policy record"))?;
        if !kinds.contains(&kind.r#type) {
            continue;
        }
        let row = serde_json::from_slice(line)
            .map_err(|_| anyhow::anyhow!("invalid native policy metadata"))?;
        if let Some(value) = select(row)? {
            return Ok(Some(value));
        }
    }
    ensure!(
        start == 0,
        "native permission context outside inspection limit"
    );
    Ok(None)
}
