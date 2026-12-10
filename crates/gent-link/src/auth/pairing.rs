use super::*;
use gent_crypto::pairing::Code;
use gent_protocol::service::pairing::{
    AbbreviatedRecord, LIFETIME, MAX_BODY, Record, Registration, valid_id,
};

impl Service {
    async fn pairing_exchange<T: serde::de::DeserializeOwned>(
        &self,
        id: &str,
        suffix: &str,
        method: Method,
        body: Option<Value>,
    ) -> Result<T> {
        ensure!(valid_id(id), "invalid pairing ID");
        let mut request = self
            .request(method, &format!("v1/node-invitations/{id}{suffix}"))?
            .bearer_auth(&self.saved.token);
        if let Some(value) = body {
            request = request.json(&value);
        }
        let (status, value) = response_limit(request, MAX_BODY + 8192).await?;
        serde_json::from_value(success(status, value)?)
            .map_err(|_| anyhow::anyhow!("invalid pairing service response"))
    }

    pub async fn pairing_create(&self, id: &str, input: &Registration) -> Result<Record> {
        let record = self
            .pairing_exchange(id, "", Method::PUT, Some(serde_json::to_value(input)?))
            .await?;
        check_binding(&record, id)?;
        Ok(record)
    }
    pub async fn pairing_read(&self, id: &str) -> Result<Record> {
        let record = self.pairing_exchange(id, "", Method::GET, None).await?;
        check_binding(&record, id)?;
        Ok(record)
    }
    pub async fn pairing_resolve(&self, code: Code) -> Result<(Code, Record)> {
        let result: AbbreviatedRecord = self
            .pairing_exchange(&code.id(), "/labels", Method::GET, None)
            .await
            .context(
                "abbreviated invitation unavailable; use the full named code from the issuing node",
            )?;
        let named = code.resolve_labels(&self.session.account_id, &result)?;
        check_binding(&result.record, &named.id())?;
        Ok((named, result.record))
    }
}

fn check_binding(record: &Record, id: &str) -> Result<()> {
    ensure!(
        record.id == id && record.created_at.checked_add(LIFETIME) == Some(record.expires_at),
        "pairing service changed request binding"
    );
    let now = super::now()?;
    ensure!(
        record.created_at <= now.saturating_add(60) && record.expires_at > now,
        "node invitation expired or is from the future"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_and_resolved_records_require_the_original_id_and_live_deadline() {
        let now = super::super::now().unwrap();
        let mut record = Record {
            id: "id".into(),
            cluster_id: "cluster".into(),
            invitation_id: "invitation".into(),
            created_at: now,
            expires_at: now + LIFETIME,
            capsule: String::new(),
        };
        check_binding(&record, "id").unwrap();
        assert!(check_binding(&record, "other").is_err());
        record.expires_at += 1;
        assert!(check_binding(&record, "id").is_err());
        for created in [now - LIFETIME, now + LIFETIME] {
            record.created_at = created;
            record.expires_at = created + LIFETIME;
            assert!(check_binding(&record, "id").is_err());
        }
    }
}
