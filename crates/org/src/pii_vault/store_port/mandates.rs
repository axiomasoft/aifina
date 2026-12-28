use super::*;

/// Standing Ed25519-signed authorization issued by a human Data Protection Officer permitting the
/// scheduled retention-expiry worker (`ActorKind::Service`) to shred `RETENTION_EXPIRED` subjects
/// for `org_id` within `[valid_from_secs, valid_until_secs]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledRetentionMandate {
    /// Unique mandate identifier (`mnd_...` or `cmd_...`).
    pub mandate_id: String,
    /// Target organization ID.
    pub org_id: OrgId,
    /// Human Data Protection Officer who signed this standing schedule mandate.
    pub authorized_by_officer_id: ActorId,
    /// Inclusive start timestamp (UTC epoch seconds).
    pub valid_from_secs: i64,
    /// Inclusive expiry timestamp (UTC epoch seconds).
    pub valid_until_secs: i64,
    /// Lowercase hex Ed25519 signature by the authorizing human officer's signing key.
    pub signature_hex: String,
}

impl ScheduledRetentionMandate {
    fn signing_digest(
        mandate_id: &str,
        org_id: &OrgId,
        authorized_by_officer_id: &ActorId,
        valid_from_secs: i64,
        valid_until_secs: i64,
    ) -> Result<[u8; 32], PiiVaultError> {
        let payload = serde_json::json!({
            "schema": "aifina.pii.scheduled_retention_mandate.v1",
            "mandateId": mandate_id,
            "orgId": org_id.as_str(),
            "authorizedByOfficerId": authorized_by_officer_id.as_str(),
            "validFromSecs": valid_from_secs,
            "validUntilSecs": valid_until_secs,
        });
        let jcs = canonicalize_jcs_bytes(&payload)
            .map_err(|e| PiiVaultError::EvidenceVerification(format!("mandate JCS error: {e}")))?;
        Ok(Sha256::digest(&jcs).into())
    }

    /// Signs a new standing [`ScheduledRetentionMandate`] using the responsible officer's Ed25519 key.
    pub fn issue_signed(
        mandate_id: impl Into<String>,
        org_id: OrgId,
        authorized_by_officer_id: ActorId,
        valid_from_secs: i64,
        valid_until_secs: i64,
        officer_signing_key: &SigningKey,
    ) -> Result<Self, PiiVaultError> {
        let mandate_id = mandate_id.into();
        if mandate_id.trim().is_empty() || valid_until_secs < valid_from_secs {
            return Err(PiiVaultError::Forbidden(
                "invalid scheduled retention mandate parameters".to_owned(),
            ));
        }
        let digest = Self::signing_digest(
            &mandate_id,
            &org_id,
            &authorized_by_officer_id,
            valid_from_secs,
            valid_until_secs,
        )?;
        let sig = officer_signing_key.sign(&digest);
        Ok(Self {
            mandate_id,
            org_id,
            authorized_by_officer_id,
            valid_from_secs,
            valid_until_secs,
            signature_hex: hex::encode(sig.to_bytes()),
        })
    }

    /// Cryptographically verifies the officer's Ed25519 signature, org scope, and basic bounds
    /// (independent of current wall-clock time, used on boot when loading persisted mandates so
    /// tampered/forged mandates fail closed immediately while naturally expired mandates don't
    /// wedge startup of other organizations).
    pub fn verify_signature(
        &self,
        expected_org_id: &OrgId,
        officer_verifying_key: &VerifyingKey,
    ) -> Result<(), PiiVaultError> {
        if self.mandate_id.trim().is_empty() || self.valid_until_secs < self.valid_from_secs {
            return Err(PiiVaultError::Forbidden(
                "invalid scheduled retention mandate parameters".to_owned(),
            ));
        }
        if &self.org_id != expected_org_id {
            return Err(PiiVaultError::Forbidden(
                "scheduled retention mandate org_id mismatch".to_owned(),
            ));
        }
        let sig_bytes = hex::decode(&self.signature_hex).map_err(|_| {
            PiiVaultError::Forbidden("invalid scheduled retention mandate signature hex".to_owned())
        })?;
        let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
            PiiVaultError::Forbidden(
                "scheduled retention mandate signature must be 64 bytes".to_owned(),
            )
        })?;
        let sig = Signature::from_bytes(&sig_arr);
        let digest = Self::signing_digest(
            &self.mandate_id,
            &self.org_id,
            &self.authorized_by_officer_id,
            self.valid_from_secs,
            self.valid_until_secs,
        )?;
        officer_verifying_key.verify(&digest, &sig).map_err(|_| {
            PiiVaultError::Forbidden(
                "scheduled retention mandate Ed25519 signature verification failed".to_owned(),
            )
        })
    }

    /// Cryptographically verifies the officer's signature, org scope, and time validity window.
    pub fn verify(
        &self,
        expected_org_id: &OrgId,
        officer_verifying_key: &VerifyingKey,
        now_epoch_secs: i64,
    ) -> Result<(), PiiVaultError> {
        self.verify_signature(expected_org_id, officer_verifying_key)?;
        if now_epoch_secs < self.valid_from_secs || now_epoch_secs > self.valid_until_secs {
            return Err(PiiVaultError::Forbidden(
                "scheduled retention mandate is expired or not yet active".to_owned(),
            ));
        }
        Ok(())
    }
}
