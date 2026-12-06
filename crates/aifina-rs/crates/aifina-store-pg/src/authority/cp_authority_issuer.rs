//! Cloud Control Plane (`aifina_cp.cp_runtime_authority_ledger`) issuer and CAS coordinator.

use std::collections::BTreeMap;

use ed25519_dalek::{SigningKey, VerifyingKey};
use sqlx::{PgPool, Row};

use crate::authority::runtime_lineage::{
    RUNTIME_AUTHORITY_MAX_TTL_MS, RUNTIME_AUTHORITY_VERSION, RuntimeAuthorityTokenPayloadV1,
    RuntimeAuthorityTokenV1, VerifiedAuthorityClaims,
};
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::map_sqlx_error;

/// Live authoritative state read from `aifina_cp.cp_runtime_authority_ledger`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpAuthorityLedgerState {
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Active assigned pod ID.
    pub pod_id: String,
    /// Placement epoch (`>= 1`).
    pub placement_epoch: i64,
    /// Immutable origin lineage UUIDv4.
    pub origin_lineage_id: String,
    /// Active writer lineage UUIDv4.
    pub active_writer_lineage_id: String,
    /// Previous writer lineage UUIDv4 (set after DR promotion).
    pub previous_writer_lineage_id: Option<String>,
    /// Authoritative writer epoch (`>= 1`).
    pub expected_writer_epoch: i64,
    /// Effect lease epoch (`>= 1`).
    pub effect_lease_epoch: i64,
    /// Monotonic external effect high-water sequence (`>= 0`).
    pub high_water_effect_seq: i64,
    /// High-water HLC string.
    pub high_water_hlc: String,
    /// Whether PITR recovery quarantine is currently active.
    pub fenced_pitr_quarantine: bool,
}

/// Cloud Control Plane issuer/verifier backed by a separate `aifina_cp` `PgPool`.
#[derive(Clone)]
pub struct CpRuntimeAuthorityIssuer {
    cp_pool: PgPool,
    kid: String,
    signing_key: SigningKey,
    trusted_keys: BTreeMap<String, VerifyingKey>,
}

impl CpRuntimeAuthorityIssuer {
    /// Creates a Cloud CP issuer with `kid`, signing key, and trusted verification ring.
    #[must_use]
    pub fn new(
        cp_pool: PgPool,
        kid: impl Into<String>,
        signing_key: SigningKey,
        mut trusted_keys: BTreeMap<String, VerifyingKey>,
    ) -> Self {
        let kid_s = kid.into();
        trusted_keys
            .entry(kid_s.clone())
            .or_insert_with(|| signing_key.verifying_key());
        Self {
            cp_pool,
            kid: kid_s,
            signing_key,
            trusted_keys,
        }
    }

    /// Returns the trusted Ed25519 verification key ring.
    #[must_use]
    pub const fn trusted_keys(&self) -> &BTreeMap<String, VerifyingKey> {
        &self.trusted_keys
    }

    /// Registers an initial authority ledger row for `org_id` idempotently.
    pub async fn register_org_ledger(
        &self,
        org_id: &str,
        pod_id: &str,
        placement_epoch: i64,
        origin_lineage_id: &str,
        active_lineage_id: &str,
        hlc: &str,
    ) -> Result<(), PgStoreError> {
        sqlx::query("SELECT aifina_cp.cp_register_authority_ledger($1, $2, $3, $4, $5, $6)")
            .bind(org_id)
            .bind(pod_id)
            .bind(placement_epoch)
            .bind(origin_lineage_id)
            .bind(active_lineage_id)
            .bind(hlc)
            .execute(&self.cp_pool)
            .await
            .map_err(|e| map_sqlx_error(e, org_id))?;
        Ok(())
    }

    /// Loads the current authoritative ledger row for `org_id`.
    pub async fn load_ledger(
        &self,
        org_id: &str,
    ) -> Result<Option<CpAuthorityLedgerState>, PgStoreError> {
        let row = sqlx::query(
            "SELECT org_id, pod_id, placement_epoch,
                    COALESCE(origin_lineage_id, active_writer_lineage_id) AS origin_lineage_id,
                    active_writer_lineage_id, previous_writer_lineage_id,
                    expected_writer_epoch, effect_lease_epoch,
                    high_water_effect_seq, high_water_hlc, fenced_pitr_quarantine
             FROM aifina_cp.cp_runtime_authority_ledger
             WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_optional(&self.cp_pool)
        .await
        .map_err(|e| map_sqlx_error(e, org_id))?;

        Ok(row.map(|r| CpAuthorityLedgerState {
            org_id: r.get("org_id"),
            pod_id: r.get("pod_id"),
            placement_epoch: r.get("placement_epoch"),
            origin_lineage_id: r.get("origin_lineage_id"),
            active_writer_lineage_id: r.get("active_writer_lineage_id"),
            previous_writer_lineage_id: r.get("previous_writer_lineage_id"),
            expected_writer_epoch: r.get("expected_writer_epoch"),
            effect_lease_epoch: r.get("effect_lease_epoch"),
            high_water_effect_seq: r.get("high_water_effect_seq"),
            high_water_hlc: r.get("high_water_hlc"),
            fenced_pitr_quarantine: r.get("fenced_pitr_quarantine"),
        }))
    }

    /// Issues a signed `RuntimeAuthorityTokenV1` (`TTL <= 180_000 ms`) for the current active writer.
    pub async fn issue_token(
        &self,
        org_id: &str,
        pod_id: &str,
        now_utc_ms: i64,
        ttl_ms: i64,
    ) -> Result<RuntimeAuthorityTokenV1, PgStoreError> {
        let ledger = self.load_ledger(org_id).await?.ok_or_else(|| {
            PgStoreError::AuthorityFenced(format!("missing CP authority ledger for `{org_id}`"))
        })?;
        if ledger.fenced_pitr_quarantine {
            return Err(PgStoreError::AuthorityFenced(format!(
                "org `{org_id}` is quarantined in PITR recovery mode"
            )));
        }
        if ledger.pod_id != pod_id {
            return Err(PgStoreError::WriterSuperseded(format!(
                "pod `{pod_id}` != authoritative pod `{}`",
                ledger.pod_id
            )));
        }
        self.sign_for_ledger(&ledger, now_utc_ms, ttl_ms)
    }

    /// Renews a `RuntimeAuthorityTokenV1` for `(caller_pod_id, caller_lineage_id, caller_writer_epoch)`,
    /// rejecting superseded zombie nodes with `409 WRITER_SUPERSEDED_BY_RECOVERY`.
    pub async fn renew_token(
        &self,
        org_id: &str,
        caller_pod_id: &str,
        caller_lineage_id: &str,
        caller_writer_epoch: i64,
        now_utc_ms: i64,
        ttl_ms: i64,
    ) -> Result<RuntimeAuthorityTokenV1, PgStoreError> {
        let ledger = self.load_ledger(org_id).await?.ok_or_else(|| {
            PgStoreError::AuthorityFenced(format!("missing CP authority ledger for `{org_id}`"))
        })?;
        if ledger.active_writer_lineage_id != caller_lineage_id
            || ledger.expected_writer_epoch != caller_writer_epoch
            || ledger.pod_id != caller_pod_id
        {
            return Err(PgStoreError::WriterSuperseded(format!(
                "WRITER_SUPERSEDED_BY_RECOVERY: caller=({}, {}, epoch {}) != authoritative=({}, {}, epoch {})",
                caller_pod_id,
                caller_lineage_id,
                caller_writer_epoch,
                ledger.pod_id,
                ledger.active_writer_lineage_id,
                ledger.expected_writer_epoch
            )));
        }
        if ledger.fenced_pitr_quarantine {
            return Err(PgStoreError::AuthorityFenced(format!(
                "org `{org_id}` is quarantined in PITR recovery mode"
            )));
        }
        self.sign_for_ledger(&ledger, now_utc_ms, ttl_ms)
    }

    /// Verifies that an unexpired token's claims still match the authoritative active writer in CP.
    pub async fn assert_current_writer_authority(
        &self,
        claims: &VerifiedAuthorityClaims,
    ) -> Result<(), PgStoreError> {
        let ledger = self.load_ledger(&claims.org_id).await?.ok_or_else(|| {
            PgStoreError::AuthorityFenced(format!(
                "missing CP authority ledger for `{}`",
                claims.org_id
            ))
        })?;
        if ledger.active_writer_lineage_id != claims.lineage_id
            || ledger.expected_writer_epoch != claims.expected_writer_epoch
            || ledger.pod_id != claims.pod_id
        {
            return Err(PgStoreError::WriterSuperseded(format!(
                "WRITER_SUPERSEDED_BY_RECOVERY: token=({}, {}, epoch {}) != authoritative=({}, {}, epoch {})",
                claims.pod_id,
                claims.lineage_id,
                claims.expected_writer_epoch,
                ledger.pod_id,
                ledger.active_writer_lineage_id,
                ledger.expected_writer_epoch
            )));
        }
        if ledger.fenced_pitr_quarantine {
            return Err(PgStoreError::AuthorityFenced(format!(
                "org `{}` is quarantined in PITR recovery mode",
                claims.org_id
            )));
        }
        if ledger.placement_epoch != claims.placement_epoch {
            return Err(PgStoreError::PlacementFenced(format!(
                "token placement_epoch {} != authoritative {}",
                claims.placement_epoch, ledger.placement_epoch
            )));
        }
        Ok(())
    }

    /// Mandatory pre-PITR step: bumps `expected_writer_epoch` and enables `fenced_pitr_quarantine`.
    pub async fn bump_writer_epoch_for_pitr(
        &self,
        org_id: &str,
        expected_writer_epoch: i64,
    ) -> Result<i64, PgStoreError> {
        let next: i64 =
            sqlx::query_scalar("SELECT aifina_cp.cp_bump_writer_epoch_for_pitr($1, $2)")
                .bind(org_id)
                .bind(expected_writer_epoch)
                .fetch_one(&self.cp_pool)
                .await
                .map_err(|e| map_sqlx_error(e, org_id))?;
        Ok(next)
    }

    /// Conditionally advances `high_water_effect_seq` in CP strictly before external gateway send.
    pub async fn advance_high_water_effect_seq(
        &self,
        org_id: &str,
        placement_epoch: i64,
        writer_epoch: i64,
        active_lineage_id: &str,
        new_effect_seq: i64,
        hlc: &str,
    ) -> Result<i64, PgStoreError> {
        let hw: i64 = sqlx::query_scalar(
            "SELECT aifina_cp.cp_advance_high_water_effect_seq($1, $2, $3, $4, $5, $6)",
        )
        .bind(org_id)
        .bind(placement_epoch)
        .bind(writer_epoch)
        .bind(active_lineage_id)
        .bind(new_effect_seq)
        .bind(hlc)
        .fetch_one(&self.cp_pool)
        .await
        .map_err(|e| map_sqlx_error(e, org_id))?;
        Ok(hw)
    }

    /// Promotes a reconciled DR standby node to active writer in CP while preserving `origin_lineage_id`.
    pub async fn promote_dr_writer(
        &self,
        org_id: &str,
        expected_writer_epoch: i64,
        new_active_lineage_id: &str,
        reconciled_effect_seq: i64,
        hlc: &str,
    ) -> Result<(i64, i64, String), PgStoreError> {
        let row = sqlx::query(
            "SELECT promoted_writer_epoch, promoted_effect_seq, origin_lineage_id
             FROM aifina_cp.cp_promote_dr_writer($1, $2, $3, $4, $5)",
        )
        .bind(org_id)
        .bind(expected_writer_epoch)
        .bind(new_active_lineage_id)
        .bind(reconciled_effect_seq)
        .bind(hlc)
        .fetch_one(&self.cp_pool)
        .await
        .map_err(|e| map_sqlx_error(e, org_id))?;

        Ok((
            row.get("promoted_writer_epoch"),
            row.get("promoted_effect_seq"),
            row.get("origin_lineage_id"),
        ))
    }

    fn sign_for_ledger(
        &self,
        ledger: &CpAuthorityLedgerState,
        now_utc_ms: i64,
        ttl_ms: i64,
    ) -> Result<RuntimeAuthorityTokenV1, PgStoreError> {
        let clamped_ttl = ttl_ms.clamp(1, RUNTIME_AUTHORITY_MAX_TTL_MS);
        let payload = RuntimeAuthorityTokenPayloadV1 {
            version: RUNTIME_AUTHORITY_VERSION.to_owned(),
            kid: self.kid.clone(),
            org_id: ledger.org_id.clone(),
            pod_id: ledger.pod_id.clone(),
            placement_epoch: ledger.placement_epoch.to_string(),
            origin_lineage_id: ledger.origin_lineage_id.clone(),
            lineage_id: ledger.active_writer_lineage_id.clone(),
            expected_writer_epoch: ledger.expected_writer_epoch.to_string(),
            high_water_effect_seq: ledger.high_water_effect_seq.to_string(),
            issued_at_utc_ms: now_utc_ms.to_string(),
            expires_at_utc_ms: now_utc_ms.saturating_add(clamped_ttl).to_string(),
        };
        RuntimeAuthorityTokenV1::sign(payload, &self.signing_key).map_err(PgStoreError::Backend)
    }
}
