use super::*;
use gent_protocol::service::pairing::{AbbreviatedRecord, Abbreviation, MAX_ENCRYPTED_LABELS};

impl Code {
    pub fn is_abbreviated(&self) -> bool {
        matches!(self.form, Form::Abbreviated)
    }

    pub fn abbreviated_id(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(b"gent/pairing-label-lookup/v1\0");
        hash.update(self.secret.as_slice());
        format!("{:x}", hash.finalize())
    }

    pub fn abbreviation(
        &self,
        account: &str,
        cluster: &str,
        invitation: &str,
        created: u64,
    ) -> Result<Abbreviation> {
        let names = self
            .names()
            .ok_or_else(|| anyhow::anyhow!("expected named invitation code"))?;
        let aad = label_context(&self.id(), account, cluster, invitation, created);
        let plaintext = Zeroizing::new(serde_json::to_vec(&names)?);
        Ok(Abbreviation {
            id: self.abbreviated_id(),
            encrypted_labels: self.encrypt(&aad, &plaintext)?,
        })
    }

    pub fn resolve_labels(self, account: &str, result: &AbbreviatedRecord) -> Result<Self> {
        ensure!(
            self.is_abbreviated(),
            "expected abbreviated invitation code"
        );
        ensure!(
            result.encrypted_labels.len() <= MAX_ENCRYPTED_LABELS,
            "invalid encrypted invitation labels"
        );
        let record = &result.record;
        let aad = label_context(
            &record.id,
            account,
            &record.cluster_id,
            &record.invitation_id,
            record.created_at,
        );
        let plaintext = self.decrypt(&aad, &result.encrypted_labels)?;
        let (cluster, node): (String, String) = serde_json::from_slice(&plaintext)
            .map_err(|_| anyhow::anyhow!("invalid encrypted invitation labels"))?;
        self.with_labels(cluster, node, &record.id)
    }

    /// Restore labels only if the original name-bound digest authenticates them.
    pub fn with_labels(mut self, cluster: String, node: String, named_id: &str) -> Result<Self> {
        ensure!(
            self.is_abbreviated(),
            "expected abbreviated invitation code"
        );
        names::validate(&cluster)?;
        names::validate(&node)?;
        self.form = Form::Named(cluster, node);
        ensure!(
            self.id() == named_id,
            "invitation labels do not match the registered code"
        );
        Ok(self)
    }
}

fn label_context(
    id: &str,
    account: &str,
    cluster: &str,
    invitation: &str,
    created: u64,
) -> Vec<u8> {
    serde_json::to_vec(&(
        "gent/pairing-labels/v1",
        id,
        account,
        cluster,
        invitation,
        created,
    ))
    .expect("string tuple")
}
