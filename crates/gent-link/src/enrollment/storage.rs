use super::*;

pub(super) fn private(path: &Path) -> Result<Snapshot> {
    let snapshot = Snapshot::read(path)?;
    snapshot.private()?;
    Ok(snapshot)
}

pub(super) fn directory(home: &Path) -> Result<PathBuf> {
    let directory = home.join("auth").join("enrollment");
    config::private_dir(&directory)?;
    Ok(directory)
}

pub(super) fn write<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    private(path)?.write(&serde_json::to_string(value)?)
}

// A private receipt lets either spelling reuse the verified invitation file,
// including the already-enrolled check that must run before network access.
#[derive(Serialize, Deserialize)]
struct CachedLabels {
    id: String,
    cluster: String,
    node: String,
}

pub(super) fn remember_labels(directory: &Path, code: &Code) -> Result<()> {
    if let Some((cluster, node)) = code.names() {
        write(
            &directory.join(format!("{}.labels", code.abbreviated_id())),
            &CachedLabels {
                id: code.id(),
                cluster: cluster.into(),
                node: node.into(),
            },
        )?;
    }
    Ok(())
}

pub(super) fn cached_code(directory: &Path, code: Code) -> Result<Code> {
    if code.is_abbreviated()
        && let Some(text) = private(&directory.join(format!("{}.labels", code.id())))?.text
    {
        let labels: CachedLabels = serde_json::from_str(&text)
            .map_err(|_| anyhow::anyhow!("invalid cached invitation labels"))?;
        ensure!(
            gent_protocol::service::pairing::valid_id(&labels.id),
            "invalid cached invitation ID"
        );
        if private(&directory.join(format!("{}.gent-invite", labels.id)))?
            .text
            .is_some()
        {
            return code.with_labels(labels.cluster, labels.node, &labels.id);
        }
    }
    Ok(code)
}

pub(super) fn code_file(path: &Path, code: &Code) -> Result<()> {
    let snapshot = private(path)?;
    let text = code.expose();
    ensure!(
        snapshot
            .text
            .as_ref()
            .is_none_or(|old| old.trim() == text.as_str()),
        "pairing code output already contains different data"
    );
    snapshot.write(&text)
}

pub(super) fn clean_approvals(directory: &Path, now: u64) -> Result<()> {
    for (index, entry) in std::fs::read_dir(directory)?.enumerate() {
        ensure!(index < 512, "pairing approval journal exceeds capacity");
        let path = entry?.path();
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".gent-invite"))
        else {
            continue;
        };
        ensure!(
            gent_protocol::service::pairing::valid_id(id),
            "invalid pairing approval filename"
        );
        let invitation = private(&path)?;
        let decoded = gent_crypto::invitation::Invitation::decode(
            invitation
                .text
                .as_deref()
                .context("missing approval invitation")?
                .as_bytes(),
        )?;
        if decoded.offer().offer.expires_at <= now {
            private(&directory.join(format!("{id}.json")))?.remove()?;
            invitation.remove()?;
        }
    }
    ensure!(
        std::fs::read_dir(directory)?.take(510).count() < 510,
        "pairing approval journal is full; retry after outstanding invitations expire"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviated_retry_checks_the_cached_labels_and_canonical_invitation_file() {
        let home = tempfile::tempdir().unwrap();
        let dir = directory(home.path()).unwrap();
        let named = Code::named("private cluster", "node.one").unwrap();
        let spelling = named.expose();
        let bare = || Code::parse(spelling.rsplit('.').next().unwrap()).unwrap();

        remember_labels(&dir, &named).unwrap();
        assert!(cached_code(&dir, bare()).unwrap().is_abbreviated());
        let path = dir.join(format!("{}.gent-invite", named.id()));
        private(&path).unwrap().write("fixture").unwrap();
        assert_eq!(cached_code(&dir, bare()).unwrap().id(), named.id());

        let receipt = dir.join(format!("{}.labels", bare().id()));
        write(
            &receipt,
            &CachedLabels {
                id: named.id(),
                cluster: "other cluster".into(),
                node: "node.one".into(),
            },
        )
        .unwrap();
        assert!(cached_code(&dir, bare()).is_err());
    }
}
