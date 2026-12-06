//! `RuntimeAuthorityGuard`, boot admission gate, `ExternalAuthorityAnchor` trait
//! (`ADR-015`, `INV-AUTH-FENCE-BEFORE-EFFECT`).

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::TenantCtx;
use aifina_ports::BoxFuture;
use ed25519_dalek::{SigningKey, VerifyingKey};
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;

use crate::authority::cp_authority_issuer::CpRuntimeAuthorityIssuer;
use crate::authority::dr_promotion::{
    ClaimDisasterRecoveryWriterCommand, DrPromotionReport, execute_claim_dr_writer,
};
use crate::authority::effect_dispatch::ExternalEffectGatewayPort;
use crate::authority::runtime_lineage::{RuntimeAuthorityTokenV1, VerifiedAuthorityClaims};
use crate::authority::server_seal_file_anchor::ServerSealFileAnchor;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue, map_sqlx_error};

/// External authority ledger snapshot: `(origin_lineage_id, active_lineage_id, writer_epoch, effect_seq, quarantined)`.
pub type AnchorLedgerSnapshot = (String, String, i64, i64, bool);

/// Unified external authority anchor abstraction (Cloud CP or On-Prem Vault + `seal.jcs`).
pub trait ExternalAuthorityAnchor: Send + Sync {
    /// Reads the authoritative external state for `org_id`.
    fn load_expected_state<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<AnchorLedgerSnapshot>, PgStoreError>>;

    /// Verifies that an unexpired token's claims still match the authoritative writer.
    fn assert_current_writer_authority<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
    ) -> BoxFuture<'a, Result<(), PgStoreError>>;

    /// Conditionally advances `high_water_effect_seq` strictly before external gateway send.
    fn advance_high_water_effect_seq<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
        new_effect_seq: i64,
        hlc: &'a str,
    ) -> BoxFuture<'a, Result<i64, PgStoreError>>;

    /// Promotes a reconciled DR standby node and returns `(promoted_writer_epoch, promoted_effect_seq, origin_lineage_id)`.
    fn promote_dr_writer<'a>(
        &'a self,
        org_id: &'a str,
        expected_writer_epoch: i64,
        new_active_lineage_id: &'a str,
        reconciled_effect_seq: i64,
        hlc: &'a str,
    ) -> BoxFuture<'a, Result<(i64, i64, String), PgStoreError>>;
}

impl ExternalAuthorityAnchor for CpRuntimeAuthorityIssuer {
    fn load_expected_state<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<AnchorLedgerSnapshot>, PgStoreError>> {
        Box::pin(async move {
            Ok(self.load_ledger(org_id).await?.map(|s| {
                (
                    s.origin_lineage_id,
                    s.active_writer_lineage_id,
                    s.expected_writer_epoch,
                    s.high_water_effect_seq,
                    s.fenced_pitr_quarantine,
                )
            }))
        })
    }

    fn assert_current_writer_authority<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
    ) -> BoxFuture<'a, Result<(), PgStoreError>> {
        Box::pin(async move { Self::assert_current_writer_authority(self, claims).await })
    }

    fn advance_high_water_effect_seq<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
        new_effect_seq: i64,
        hlc: &'a str,
    ) -> BoxFuture<'a, Result<i64, PgStoreError>> {
        Box::pin(async move {
            Self::advance_high_water_effect_seq(
                self,
                &claims.org_id,
                claims.placement_epoch,
                claims.expected_writer_epoch,
                &claims.lineage_id,
                new_effect_seq,
                hlc,
            )
            .await
        })
    }

    fn promote_dr_writer<'a>(
        &'a self,
        org_id: &'a str,
        expected_writer_epoch: i64,
        new_active_lineage_id: &'a str,
        reconciled_effect_seq: i64,
        hlc: &'a str,
    ) -> BoxFuture<'a, Result<(i64, i64, String), PgStoreError>> {
        Box::pin(async move {
            Self::promote_dr_writer(
                self,
                org_id,
                expected_writer_epoch,
                new_active_lineage_id,
                reconciled_effect_seq,
                hlc,
            )
            .await
        })
    }
}

/// Thread-safe On-Prem external anchor adapter combining `ServerSealFileAnchor` and its signing key.
pub struct OnPremSealAnchorAdapter {
    inner: Arc<Mutex<ServerSealFileAnchor>>,
    signing_key: SigningKey,
}

impl OnPremSealAnchorAdapter {
    /// Wraps a [`ServerSealFileAnchor`] with its Ed25519 signing key.
    #[must_use]
    pub fn new(anchor: ServerSealFileAnchor, signing_key: SigningKey) -> Self {
        Self {
            inner: Arc::new(Mutex::new(anchor)),
            signing_key,
        }
    }
}

impl ExternalAuthorityAnchor for OnPremSealAnchorAdapter {
    fn load_expected_state<'a>(
        &'a self,
        _org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<AnchorLedgerSnapshot>, PgStoreError>> {
        Box::pin(async move {
            let mut guard = self.inner.lock().await;
            let inconsistent = guard.assert_active_and_consistent().is_err();
            let s = guard.seal();
            Ok(Some((
                s.origin_lineage_id.clone(),
                s.active_lineage_id.clone(),
                i64::try_from(s.expected_writer_epoch).unwrap_or(i64::MAX),
                i64::try_from(s.high_water_effect_seq).unwrap_or(i64::MAX),
                inconsistent,
            )))
        })
    }

    fn assert_current_writer_authority<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
    ) -> BoxFuture<'a, Result<(), PgStoreError>> {
        Box::pin(async move {
            let mut guard = self.inner.lock().await;
            guard
                .assert_active_and_consistent()
                .map_err(|e| PgStoreError::AuthorityFenced(e.to_string()))?;
            let s = guard.seal();
            if s.active_lineage_id != claims.lineage_id
                || s.expected_writer_epoch != (claims.expected_writer_epoch as u64)
            {
                return Err(PgStoreError::WriterSuperseded(format!(
                    "WRITER_SUPERSEDED_BY_RECOVERY: token=({}, {}) != seal=({}, {})",
                    claims.lineage_id,
                    claims.expected_writer_epoch,
                    s.active_lineage_id,
                    s.expected_writer_epoch
                )));
            }
            Ok(())
        })
    }

    fn advance_high_water_effect_seq<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
        new_effect_seq: i64,
        _hlc: &'a str,
    ) -> BoxFuture<'a, Result<i64, PgStoreError>> {
        Box::pin(async move {
            let mut guard = self.inner.lock().await;
            let s = guard.seal().clone();
            if s.active_lineage_id != claims.lineage_id
                || s.expected_writer_epoch != (claims.expected_writer_epoch as u64)
            {
                return Err(PgStoreError::WriterSuperseded(
                    "WRITER_SUPERSEDED_BY_RECOVERY".to_owned(),
                ));
            }
            let seq_u64 = u64::try_from(new_effect_seq)
                .map_err(|_| PgStoreError::Backend("negative effect_seq".to_owned()))?;
            guard
                .advance_high_water_effect_seq(seq_u64, &self.signing_key)
                .map_err(|e| PgStoreError::AuthorityFenced(e.to_string()))?;
            Ok(new_effect_seq)
        })
    }

    fn promote_dr_writer<'a>(
        &'a self,
        _org_id: &'a str,
        _expected_writer_epoch: i64,
        new_active_lineage_id: &'a str,
        reconciled_effect_seq: i64,
        _hlc: &'a str,
    ) -> BoxFuture<'a, Result<(i64, i64, String), PgStoreError>> {
        Box::pin(async move {
            let mut guard = self.inner.lock().await;
            let seq_u64 = u64::try_from(reconciled_effect_seq.max(0)).unwrap_or(0);
            let (epoch, origin) = guard
                .promote_writer(new_active_lineage_id.to_owned(), seq_u64, &self.signing_key)
                .map_err(|e| PgStoreError::AuthorityFenced(e.to_string()))?;
            let epoch_i64 = i64::try_from(epoch).unwrap_or(i64::MAX);
            let hw = i64::try_from(guard.seal().high_water_effect_seq).unwrap_or(i64::MAX);
            Ok((epoch_i64, hw, origin))
        })
    }
}

/// Snapshot of `public.sys_runtime_lineage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbRuntimeLineageRow {
    /// Organization ID.
    pub org_id: String,
    /// Immutable origin lineage UUIDv4.
    pub origin_lineage_id: String,
    /// Active writer lineage UUIDv4.
    pub lineage_id: String,
    /// Local DB writer epoch.
    pub db_writer_epoch: i64,
    /// Local DB last external effect sequence.
    pub last_external_effect_seq: i64,
    /// Whether ordinary writes are fenced.
    pub fenced_read_only: bool,
    /// Reconciliation status (`CLEAN`, `FENCED_RECONCILIATION_MODE`, `CLONED_INSTANCE_READ_ONLY`).
    pub reconciliation_status: String,
}

/// Boot admission verdict returned by [`RuntimeAuthorityGuard::verify_boot_admission`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityBootVerdict {
    /// Whether background egress workers (Bank, 54-FZ, EDO, TKS) are permitted to start.
    pub allow_workers: bool,
    /// Current DB reconciliation status.
    pub reconciliation_status: String,
    /// Diagnostic reason if fenced.
    pub reason: Option<String>,
}

/// Guard enforcing `INV-AUTH-FENCE-BEFORE-EFFECT` at startup, renewal, and DR promotion.
pub struct RuntimeAuthorityGuard;

impl RuntimeAuthorityGuard {
    /// Loads `public.sys_runtime_lineage` within a read `TenantTx`.
    pub async fn load_db_lineage(
        db_pool: &PgPool,
        ctx: &TenantCtx,
        placement_epoch: i64,
    ) -> Result<Option<DbRuntimeLineageRow>, PgStoreError> {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, placement_epoch, false)?;
        let mut tx = TenantTx::begin(db_pool, TenantTxPrologue::read(prologue)).await?;
        let row = sqlx::query(
            "SELECT org_id, origin_lineage_id, lineage_id, db_writer_epoch,
                    last_external_effect_seq, fenced_read_only, reconciliation_status
             FROM public.sys_runtime_lineage
             WHERE org_id = $1",
        )
        .bind(ctx.org_id.as_str())
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()))?;
        tx.commit().await?;

        Ok(row.map(|r| DbRuntimeLineageRow {
            org_id: r.get("org_id"),
            origin_lineage_id: r.get("origin_lineage_id"),
            lineage_id: r.get("lineage_id"),
            db_writer_epoch: r.get("db_writer_epoch"),
            last_external_effect_seq: r.get("last_external_effect_seq"),
            fenced_read_only: r.get("fenced_read_only"),
            reconciliation_status: r.get("reconciliation_status"),
        }))
    }

    /// Verifies worker boot admission BEFORE launching Bank, 54-FZ, or EDO background workers.
    pub async fn verify_boot_admission(
        db_pool: &PgPool,
        ctx: &TenantCtx,
        placement_epoch: i64,
        anchor: &dyn ExternalAuthorityAnchor,
        token_opt: Option<&RuntimeAuthorityTokenV1>,
        trusted_keys: &BTreeMap<String, VerifyingKey>,
        now_utc_ms: i64,
    ) -> Result<AuthorityBootVerdict, PgStoreError> {
        let Some(db_row) = Self::load_db_lineage(db_pool, ctx, placement_epoch).await? else {
            return Err(PgStoreError::AuthorityFenced(format!(
                "missing sys_runtime_lineage for `{}`",
                ctx.org_id
            )));
        };

        let anchor_res = anchor.load_expected_state(ctx.org_id.as_str()).await;
        let fence_target: Option<(&str, String)> = match anchor_res {
            Err(e) => Some(("FENCED_RECONCILIATION_MODE", e.to_string())),
            Ok(None) => Some((
                "CLONED_INSTANCE_READ_ONLY",
                "missing external authority anchor for DB lineage".to_owned(),
            )),
            Ok(Some((exp_origin, exp_active, exp_epoch, exp_hw, quarantined))) => {
                if quarantined {
                    Some((
                        "FENCED_RECONCILIATION_MODE",
                        "external anchor quarantined".to_owned(),
                    ))
                } else if db_row.origin_lineage_id != exp_origin {
                    Some((
                        "CLONED_INSTANCE_READ_ONLY",
                        format!(
                            "origin mismatch: {} != {exp_origin}",
                            db_row.origin_lineage_id
                        ),
                    ))
                } else if db_row.lineage_id != exp_active {
                    Some((
                        "CLONED_INSTANCE_READ_ONLY",
                        format!(
                            "active lineage mismatch: {} != {exp_active}",
                            db_row.lineage_id
                        ),
                    ))
                } else if db_row.db_writer_epoch < exp_epoch {
                    Some((
                        "FENCED_RECONCILIATION_MODE",
                        format!(
                            "PITR epoch rollback: {} < {exp_epoch}",
                            db_row.db_writer_epoch
                        ),
                    ))
                } else if db_row.last_external_effect_seq < exp_hw {
                    Some((
                        "FENCED_RECONCILIATION_MODE",
                        format!(
                            "PITR effect rollback: {} < {exp_hw}",
                            db_row.last_external_effect_seq
                        ),
                    ))
                } else if let Some(tok) = token_opt {
                    match tok.verify(trusted_keys, now_utc_ms) {
                        Ok(claims)
                            if claims.org_id == ctx.org_id.as_str()
                                && claims.lineage_id == exp_active
                                && claims.expected_writer_epoch == exp_epoch =>
                        {
                            None
                        }
                        Ok(_) => Some((
                            "FENCED_RECONCILIATION_MODE",
                            "token claims do not match external anchor".to_owned(),
                        )),
                        Err(e) => Some(("FENCED_RECONCILIATION_MODE", e)),
                    }
                } else {
                    None
                }
            }
        };

        if let Some((status, reason)) = fence_target {
            Self::quarantine_lineage_state(db_pool, ctx, placement_epoch, status, now_utc_ms)
                .await?;
            return Err(PgStoreError::AuthorityFenced(reason));
        }

        if db_row.fenced_read_only || db_row.reconciliation_status != "CLEAN" {
            return Err(PgStoreError::AuthorityFenced(format!(
                "DB already fenced in status `{}`",
                db_row.reconciliation_status
            )));
        }

        Ok(AuthorityBootVerdict {
            allow_workers: true,
            reconciliation_status: db_row.reconciliation_status,
            reason: None,
        })
    }

    /// Delegates `ClaimDisasterRecoveryWriterCommand` to `dr_promotion::execute_claim_dr_writer`.
    /// `authority_pool` MUST be connected as a privileged `aifina_migrator` / `axioma_ledger_guard`
    /// role authorized to call `axioma.promote_runtime_lineage_dr` (ordinary runtime roles cannot clear quarantine!).
    #[allow(clippy::too_many_arguments)]
    pub async fn claim_disaster_recovery_writer(
        db_pool: &PgPool,
        authority_pool: &PgPool,
        ctx: &TenantCtx,
        placement_epoch: i64,
        anchor: &dyn ExternalAuthorityAnchor,
        gateway: &dyn ExternalEffectGatewayPort,
        owner_recovery_pubkey: &VerifyingKey,
        cmd: &ClaimDisasterRecoveryWriterCommand,
        now_utc_ms: i64,
    ) -> Result<DrPromotionReport, PgStoreError> {
        execute_claim_dr_writer(
            db_pool,
            authority_pool,
            ctx,
            placement_epoch,
            anchor,
            gateway,
            owner_recovery_pubkey,
            cmd,
            now_utc_ms,
        )
        .await
    }

    /// Tightens `public.sys_runtime_lineage` into quarantine via `axioma.quarantine_runtime_lineage`
    /// (callable by runtime/worker roles; can NEVER clear quarantine or set `CLEAN`).
    pub(crate) async fn quarantine_lineage_state(
        db_pool: &PgPool,
        ctx: &TenantCtx,
        placement_epoch: i64,
        reconciliation_status: &str,
        now_utc_ms: i64,
    ) -> Result<(), PgStoreError> {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, placement_epoch, false)?;
        let mut tx = TenantTx::begin(db_pool, TenantTxPrologue::write(prologue)).await?;
        sqlx::query("SELECT axioma.quarantine_runtime_lineage($1, $2, $3)")
            .bind(ctx.org_id.as_str())
            .bind(reconciliation_status)
            .bind(now_utc_ms)
            .execute(tx.conn())
            .await
            .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()))?;
        tx.commit().await
    }

    /// Clears quarantine and promotes `public.sys_runtime_lineage` to `CLEAN` via privileged
    /// `axioma.promote_runtime_lineage_dr` (requires `aifina_migrator` role + verified signed clearance).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn promote_lineage_state_dr(
        authority_pool: &PgPool,
        ctx: &TenantCtx,
        placement_epoch: i64,
        lineage_id: &str,
        writer_epoch: i64,
        effect_seq: i64,
        clearance_jcs: &str,
        clearance_sig_hex: &str,
        now_utc_ms: i64,
    ) -> Result<(), PgStoreError> {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, placement_epoch, false)?;
        let mut tx = TenantTx::begin(authority_pool, TenantTxPrologue::write(prologue)).await?;
        sqlx::query("SELECT axioma.promote_runtime_lineage_dr($1, $2, $3, $4, $5, $6, $7)")
            .bind(ctx.org_id.as_str())
            .bind(lineage_id)
            .bind(writer_epoch)
            .bind(effect_seq)
            .bind(clearance_jcs)
            .bind(clearance_sig_hex)
            .bind(now_utc_ms)
            .execute(tx.conn())
            .await
            .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()))?;
        tx.commit().await
    }
}
