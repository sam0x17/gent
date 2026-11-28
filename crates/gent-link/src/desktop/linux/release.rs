//! GitHub release binaries are optional. Verify the exact tag, byte count and
//! GitHub's SHA-256 asset digest before the first execution of a downloaded file.
use crate::build_info::{Build, valid_commit};
use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{fs::File, io::Write, time::Duration};

const API: &str = "https://api.github.com/repos/sam0x17/gent";
const PUBLIC: &str = "https://github.com/sam0x17/gent/releases/download";
const MAX_BINARY: u64 = 128 * 1024 * 1024;

#[derive(Deserialize)]
struct Object {
    sha: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Reference {
    object: Object,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

fn sha256(asset: &Asset) -> Result<&str> {
    let hex = asset
        .digest
        .as_deref()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("GitHub release asset has no SHA-256 digest")?;
    ensure!(
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "invalid GitHub release asset digest"
    );
    Ok(hex)
}

async fn tag_commit(client: &Client, api: &str, tag: &str) -> Result<String> {
    let tag: Reference = client
        .get(format!("{api}/git/ref/tags/{tag}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut object = tag.object;
    for _ in 0..8 {
        ensure!(valid_commit(&object.sha), "invalid GitHub tag object");
        if object.kind == "commit" {
            return Ok(object.sha);
        }
        ensure!(object.kind == "tag", "release tag must point to a commit");
        let tag: Reference = client
            .get(format!("{api}/git/tags/{}", object.sha))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        object = tag.object;
    }
    anyhow::bail!("too many nested release tags")
}

pub(super) async fn download(build: &Build, output: &mut File) -> Result<bool> {
    let client = Client::builder()
        .https_only(true)
        .user_agent("gent-link/desktop")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .build()?;
    from_release(&client, API, PUBLIC, build, output).await
}

async fn from_release(
    client: &Client,
    api: &str,
    public: &str,
    build: &Build,
    output: &mut File,
) -> Result<bool> {
    let tag = format!("v{}", build.version);
    let response = client
        .get(format!("{api}/releases/tags/{tag}"))
        .send()
        .await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(false);
    }
    let release: Release = response.error_for_status()?.json().await?;
    ensure!(
        release.tag_name == tag && !release.draft && !release.prerelease,
        "unexpected desktop release metadata"
    );
    let name = format!("gent-desktop-{}", build.target);
    let mut matches = release.assets.iter().filter(|asset| asset.name == name);
    let Some(asset) = matches.next() else {
        return Ok(false);
    };
    ensure!(matches.next().is_none(), "ambiguous desktop release asset");
    if tag_commit(client, api, &tag).await? != build.commit {
        // Beta and pre-release checkouts may have the same version as the last tag.
        return Ok(false);
    }
    let url = format!("{public}/{tag}/{name}");
    ensure!(
        asset.state == "uploaded"
            && asset.browser_download_url == url
            && (1..=MAX_BINARY).contains(&asset.size),
        "invalid desktop release asset"
    );
    let expected = sha256(asset)?;
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut hash = Sha256::new();
    let mut size = 0;
    while let Some(bytes) = response.chunk().await? {
        size += bytes.len() as u64;
        ensure!(
            size <= asset.size,
            "desktop release download exceeds the published size"
        );
        hash.update(&bytes);
        output.write_all(&bytes)?;
    }
    ensure!(
        size == asset.size && format!("{:x}", hash.finalize()) == expected,
        "desktop release download did not match the published digest"
    );
    Ok(true)
}

#[cfg(test)]
mod tests;
