//! Real PostgreSQL 19.0 (`TenantTx` + Paired `FORCE RLS` + `SELECT ... FOR UPDATE`)
//! implementation of [`aifina_org::pii_vault::PiiVaultStore`].

mod mutations;
mod queries;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aifina_core::PrefixedUlid;
use aifina_org::pii_vault::store_port::{FencedDestructionState, LoadedSubjectState};
use aifina_org::pii_vault::{
    BlindIndexFieldKind, BlindIndexRecord, DestructionActRecord, DestructionAuditAttribution,
    DestructionSlot, PiiVaultError, PiiVaultReadAuditEntry, PiiVaultStore, RetentionHoldRecord,
    SubjectRecord, VaultCipherRecord, VaultKeyRecord, VaultStatus, check_full_shred_eligibility,
    check_sod10_litigation_release_vs_shred, compute_release_retain_until,
    extend_retention_deadline,
};
use aifina_ports::BoxFuture;
use sqlx::{PgPool, Row};

use crate::placement_router::PlacementRouter;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue};

use self::mutations::{
    apply_destruction_in_pg, insert_bundle_in_pg, register_hold_in_pg, release_hold_in_pg,
};
use self::queries::{
    load_committed_destruction_acts_in_conn, load_destruction_act_in_conn,
    load_subject_blind_indexes_in_conn, load_subject_state_in_conn, map_sqlx_pii_err,
};

/// Inserts `public.party_party` and the complete encrypted PII Vault subject bundle
/// (`pii_vault_subject`, `pii_vault_key`, `pii_vault_cipher`, `pii_vault_blind_index`) inside an
/// ALREADY-OPEN [`TenantTx`] so `POST /api/v1/org/parties` atomically co-commits party, vault
/// subject, sanitized `sys_outbox`, and `cmd_receipt` (`201 Created`) in ONE PostgreSQL TX2
/// (`Blocker 2` regression fix: failed creation NEVER caches `201 Created`!).
#[allow(clippy::too_many_arguments)]
pub async fn insert_person_party_and_subject_bundle_in_tx(
    tx: &mut TenantTx<'_>,
    party_id: &str,
    party_kind: &str,
    party_name: &str,
    subject: &SubjectRecord,
    keys: &[VaultKeyRecord],
    ciphers: &[VaultCipherRecord],
    blind_indexes: &[BlindIndexRecord],
    created_at_ms: i64,
) -> Result<(), PgStoreError> {
    sqlx::query(
        "INSERT INTO public.party_party
         (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path, pii_subject_id)
         VALUES ($1, $2, $3, $4, $5, lower($5 COLLATE \"C\"), '{}', TRUE, FALSE, '/', $6)",
    )
    .bind(party_id)
    .bind(&subject.org_id)
    .bind(created_at_ms)
    .bind(party_kind)
    .bind(party_name)
    .bind(&subject.id)
    .execute(tx.conn())
    .await
    .map_err(|e| PgStoreError::Backend(format!("party_party insert failed: {e}")))?;

    insert_bundle_in_pg(tx.conn(), subject, keys, ciphers, blind_indexes)
        .await
        .map_err(|e| PgStoreError::Backend(format!("pii_vault subject bundle insert failed: {e}")))
}

enum PgPoolSource {
    Static { pool: PgPool, placement_epoch: i64 },
    Routed(Arc<PlacementRouter>),
}

/// PostgreSQL 19.0 `FORCE RLS` adapter for [`PiiVaultStore`] running as the application role
/// (`aifina_runtime` / `axioma_app`) via [`TenantTx`].
///
/// Supports both a static [`PgPool`] (direct tests / single-pod tools) and dynamic
/// [`PlacementRouter`] resolution (production multi-pod PG server, `Blocker 1`).
pub struct PgPiiVaultStore {
    source: PgPoolSource,
    tenant_id: String,
    actor_id: String,
    active_persona: String,
    inject_audit_failure: AtomicBool,
}

impl PgPiiVaultStore {
    /// Creates a [`PgPiiVaultStore`] bound to an application-role (`aifina_runtime`) [`PgPool`].
    #[must_use]
    pub fn new(
        pool: PgPool,
        tenant_id: impl Into<String>,
        actor_id: impl Into<String>,
        active_persona: impl Into<String>,
        placement_epoch: i64,
    ) -> Self {
        Self {
            source: PgPoolSource::Static {
                pool,
                placement_epoch,
            },
            tenant_id: tenant_id.into(),
            actor_id: actor_id.into(),
            active_persona: active_persona.into(),
            inject_audit_failure: AtomicBool::new(false),
        }
    }

    /// Creates a [`PgPiiVaultStore`] dynamically resolving each org's Data Plane `rw_pool` and
    /// `placement_epoch` through [`PlacementRouter`] (`Blocker 1` production PG persistence).
    #[must_use]
    pub fn from_router(
        router: Arc<PlacementRouter>,
        tenant_id: impl Into<String>,
        actor_id: impl Into<String>,
        active_persona: impl Into<String>,
    ) -> Self {
        Self {
            source: PgPoolSource::Routed(router),
            tenant_id: tenant_id.into(),
            actor_id: actor_id.into(),
            active_persona: active_persona.into(),
            inject_audit_failure: AtomicBool::new(false),
        }
    }

    /// Toggles fault injection for durable `authz_read_audit` writes (proves fail-closed disclosure!).
    pub fn set_inject_audit_failure(&self, fail: bool) {
        self.inject_audit_failure.store(fail, Ordering::SeqCst);
    }

    async fn resolve_pool_and_prologue(
        &self,
        org_id: &str,
        is_write: bool,
    ) -> Result<(PgPool, TenantTxPrologue), PiiVaultError> {
        let (pool, placement_epoch) = match &self.source {
            PgPoolSource::Static {
                pool,
                placement_epoch,
            } => (pool.clone(), *placement_epoch),
            PgPoolSource::Routed(router) => {
                let route = router
                    .resolve(org_id)
                    .await
                    .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
                (route.rw_pool, route.placement_epoch)
            }
        };
        let ctx = TenantPrologueCtx {
            tenant_id: self.tenant_id.clone(),
            org_id: org_id.to_owned(),
            actor_id: self.actor_id.clone(),
            active_persona: self.active_persona.clone(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch,
        };
        let prologue = if is_write {
            TenantTxPrologue::write(ctx)
        } else {
            TenantTxPrologue::read(ctx)
        };
        Ok((pool, prologue))
    }

    /// Returns `true` iff `public.pii_vault_subject` exists in the resolved PG database for `org_id`.
    pub async fn has_pii_vault_schema(&self, org_id: &str) -> Result<bool, PiiVaultError> {
        let (pool, prologue) = self.resolve_pool_and_prologue(org_id, false).await?;
        let mut tx = TenantTx::begin(&pool, prologue)
            .await
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let exists: bool =
            sqlx::query_scalar("SELECT to_regclass('public.pii_vault_subject') IS NOT NULL")
                .fetch_one(tx.conn())
                .await
                .map_err(map_sqlx_pii_err)?;
        tx.commit()
            .await
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        Ok(exists)
    }

    /// Persists a `party_party` row in PostgreSQL under `TenantTx` + `FORCE RLS`
    /// (strictly using surrogate name `Физлицо #<party_id>` for `kind = 'person'`).
    pub async fn insert_party_row(
        &self,
        org_id: &str,
        party_id: &str,
        kind: &str,
        name: &str,
        pii_subject_id: Option<&str>,
        created_at_ms: i64,
    ) -> Result<(), PiiVaultError> {
        let (pool, prologue) = self.resolve_pool_and_prologue(org_id, true).await?;
        let mut tx = TenantTx::begin(&pool, prologue)
            .await
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        sqlx::query(
            "INSERT INTO public.party_party
             (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path, pii_subject_id)
             VALUES ($1, $2, $3, $4, $5, lower($5 COLLATE \"C\"), '{}', TRUE, FALSE, '/', $6)
             ON CONFLICT (org_id, id) DO NOTHING",
        )
        .bind(party_id)
        .bind(org_id)
        .bind(created_at_ms)
        .bind(kind)
        .bind(name)
        .bind(pii_subject_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_pii_err)?;
        tx.commit()
            .await
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        Ok(())
    }
}

impl PiiVaultStore for PgPiiVaultStore {
    fn insert_subject_bundle<'a>(
        &'a self,
        subject: &'a SubjectRecord,
        keys: &'a [VaultKeyRecord],
        ciphers: &'a [VaultCipherRecord],
        blind_indexes: &'a [BlindIndexRecord],
    ) -> BoxFuture<'a, Result<(), PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self
                .resolve_pool_and_prologue(&subject.org_id, true)
                .await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            insert_bundle_in_pg(tx.conn(), subject, keys, ciphers, blind_indexes).await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(())
        })
    }

    fn load_subject_state<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
    ) -> BoxFuture<'a, Result<LoadedSubjectState, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(org_id, false).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let state = load_subject_state_in_conn(tx.conn(), org_id, subject_id, false).await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(state)
        })
    }

    fn load_destruction_act<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        slot: DestructionSlot,
    ) -> BoxFuture<'a, Result<Option<DestructionActRecord>, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(org_id, false).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let act = load_destruction_act_in_conn(tx.conn(), org_id, subject_id, slot).await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(act)
        })
    }

    fn record_read_audit_durable<'a>(
        &'a self,
        entry: &'a PiiVaultReadAuditEntry,
    ) -> BoxFuture<'a, Result<(), PiiVaultError>> {
        Box::pin(async move {
            if self.inject_audit_failure.load(Ordering::SeqCst) {
                return Err(PiiVaultError::Storage(
                    "injected PG authz_read_audit durable write failure".to_owned(),
                ));
            }
            let (pool, prologue) = self.resolve_pool_and_prologue(&entry.org_id, true).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let audit_id = PrefixedUlid::generate("aud")
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?
                .to_string();
            let channel = entry.statutory_purpose.as_deref().map_or_else(
                || entry.ability_key.clone(),
                |p| format!("{}:{p}", entry.ability_key),
            );
            sqlx::query(
                "SELECT axioma.fn_record_authz_read_audit($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
            )
            .bind(&audit_id)
            .bind(entry.recorded_at_ms)
            .bind(&entry.org_id)
            .bind(&entry.actor_id)
            .bind("human")
            .bind(Some(entry.actor_id.as_str()))
            .bind("pii_vault_subject")
            .bind(&entry.subject_id)
            .bind("pii_subject")
            .bind(&channel)
            .bind(1i64)
            .execute(tx.conn())
            .await
            .map_err(map_sqlx_pii_err)?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(())
        })
    }

    fn register_retention_hold<'a>(
        &'a self,
        hold: &'a RetentionHoldRecord,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(&hold.org_id, true).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let (subj_before, _, _, _) =
                load_subject_state_in_conn(tx.conn(), &hold.org_id, &hold.subject_id, true).await?;
            if subj_before.vault_status == VaultStatus::CryptoShredded
                || subj_before.pending_destruction_slot == Some(DestructionSlot::AllSubjectKeys)
            {
                return Err(PiiVaultError::AlreadyShredded(format!(
                    "cannot register retention hold on subject {} during or after full destruction",
                    hold.subject_id
                )));
            }
            register_hold_in_pg(tx.conn(), hold).await?;
            let (subj, _, _, _) =
                load_subject_state_in_conn(tx.conn(), &hold.org_id, &hold.subject_id, false)
                    .await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(subj)
        })
    }

    fn release_retention_hold<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        hold_id: &'a str,
        released_by_actor_id: &'a str,
        release_year: i16,
        released_at_ms: i64,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(org_id, true).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let (subj_before, _, _, _) =
                load_subject_state_in_conn(tx.conn(), org_id, subject_id, true).await?;
            let retain_years_opt: Option<i32> = sqlx::query_scalar(
                "SELECT retain_years_after_release FROM public.pii_vault_retention_hold
                 WHERE org_id = $1 AND subject_id = $2 AND id = $3 AND released_at IS NULL",
            )
            .bind(org_id)
            .bind(subject_id)
            .bind(hold_id)
            .fetch_optional(tx.conn())
            .await
            .map_err(map_sqlx_pii_err)?;
            let Some(retain_years_i32) = retain_years_opt else {
                return Err(PiiVaultError::Storage(format!(
                    "open retention hold '{hold_id}' not found for subject '{subject_id}'"
                )));
            };
            let retain_years = u16::try_from(retain_years_i32).map_err(|_| {
                PiiVaultError::InvalidIdentifier(
                    "stored retain_years_after_release out of range".to_owned(),
                )
            })?;
            let computed = compute_release_retain_until(release_year, retain_years)?;
            let extended = extend_retention_deadline(
                subj_before.effective_retain_until.as_deref(),
                &computed,
            )?;
            release_hold_in_pg(
                tx.conn(),
                org_id,
                subject_id,
                hold_id,
                released_by_actor_id,
                released_at_ms,
                &extended,
            )
            .await?;
            let (subj, _, _, _) =
                load_subject_state_in_conn(tx.conn(), org_id, subject_id, false).await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(subj)
        })
    }

    fn fence_destruction_operation<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        slot: DestructionSlot,
        shred_actor_id: &'a str,
        candidate_op_id: &'a str,
        initial_state_json: &'a str,
        today_utc_iso: &'a str,
    ) -> BoxFuture<'a, Result<FencedDestructionState, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(org_id, true).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let (subj, keys, _ciphers, holds) =
                load_subject_state_in_conn(tx.conn(), org_id, subject_id, true).await?;
            // Major 2 invariant: NEVER reuse a pending operation belonging to a different scope!
            if subj.pending_destruction_op_id.is_some()
                && subj.pending_destruction_slot != Some(slot)
            {
                return Err(PiiVaultError::EvidenceVerification(format!(
                    "pending destruction operation {:?} for scope {:?} must finish before starting {:?}",
                    subj.pending_destruction_op_id, subj.pending_destruction_slot, slot
                )));
            }
            let open_holds = holds.iter().filter(|h| h.released_at.is_none()).count();
            if slot == DestructionSlot::AllSubjectKeys {
                check_full_shred_eligibility(&subj, open_holds, today_utc_iso)?;
                // Major 1 invariant: enforce SOD-10 strictly BEFORE committing the read fence!
                check_sod10_litigation_release_vs_shred(&holds, shred_actor_id)?;
            }
            if subj.pending_destruction_op_id.is_none() {
                sqlx::query(
                    "UPDATE public.pii_vault_subject
                     SET pending_destruction_op_id = $3,
                         pending_destruction_slot = $4,
                         pending_op_state_json = $5
                     WHERE org_id = $1 AND id = $2",
                )
                .bind(org_id)
                .bind(subject_id)
                .bind(candidate_op_id)
                .bind(slot.as_sql())
                .bind(initial_state_json)
                .execute(tx.conn())
                .await
                .map_err(map_sqlx_pii_err)?;
            }
            let (updated, _, _, _) =
                load_subject_state_in_conn(tx.conn(), org_id, subject_id, false).await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok((updated, keys, holds))
        })
    }

    fn save_pending_op_state<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        operation_id: &'a str,
        state_json: &'a str,
    ) -> BoxFuture<'a, Result<(), PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(org_id, true).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            sqlx::query(
                "UPDATE public.pii_vault_subject
                 SET pending_op_state_json = $4
                 WHERE org_id = $1 AND id = $2 AND pending_destruction_op_id = $3",
            )
            .bind(org_id)
            .bind(subject_id)
            .bind(operation_id)
            .bind(state_json)
            .execute(tx.conn())
            .await
            .map_err(map_sqlx_pii_err)?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(())
        })
    }

    fn commit_destruction_guarded<'a>(
        &'a self,
        act: &'a DestructionActRecord,
        destroyed_at_ms: i64,
        journal_payload_jcs: &'a str,
        correlation_id: &'a str,
        audit_attribution: &'a DestructionAuditAttribution,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(&act.org_id, true).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let _ =
                load_subject_state_in_conn(tx.conn(), &act.org_id, &act.subject_id, true).await?;
            apply_destruction_in_pg(
                tx.conn(),
                act,
                destroyed_at_ms,
                journal_payload_jcs,
                correlation_id,
                audit_attribution,
            )
            .await?;
            let (subj, _, _, _) =
                load_subject_state_in_conn(tx.conn(), &act.org_id, &act.subject_id, false).await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(subj)
        })
    }

    fn load_subject_blind_indexes<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<BlindIndexRecord>, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(org_id, false).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let indexes = load_subject_blind_indexes_in_conn(tx.conn(), org_id, subject_id).await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(indexes)
        })
    }

    fn lookup_subjects_by_blind_index<'a>(
        &'a self,
        org_id: &'a str,
        field_kind: BlindIndexFieldKind,
        hmac_sha256_hex: &'a str,
    ) -> BoxFuture<'a, Result<Vec<String>, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(org_id, false).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let rows = sqlx::query(
                "SELECT DISTINCT subject_id FROM public.pii_vault_blind_index
                 WHERE org_id = $1 AND field_kind = $2 AND hmac_sha256_hex = $3",
            )
            .bind(org_id)
            .bind(field_kind.as_sql())
            .bind(hmac_sha256_hex)
            .fetch_all(tx.conn())
            .await
            .map_err(map_sqlx_pii_err)?;
            let mut ids = Vec::with_capacity(rows.len());
            for r in rows {
                ids.push(r.try_get(0).map_err(map_sqlx_pii_err)?);
            }
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(ids)
        })
    }

    fn replay_verified_destruction_act<'a>(
        &'a self,
        act: &'a DestructionActRecord,
        journal_payload_jcs: &'a str,
    ) -> BoxFuture<'a, Result<bool, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(&act.org_id, true).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let subject_exists: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .fetch_one(tx.conn())
            .await
            .map_err(map_sqlx_pii_err)?;
            if subject_exists == 0 {
                tx.commit()
                    .await
                    .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
                return Ok(false);
            }
            let _ =
                load_subject_state_in_conn(tx.conn(), &act.org_id, &act.subject_id, true).await?;
            let existing: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM public.pii_vault_destruction_act
                 WHERE org_id = $1 AND subject_id = $2 AND destroyed_slot = $3",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .bind(act.destroyed_slot.as_sql())
            .fetch_one(tx.conn())
            .await
            .map_err(map_sqlx_pii_err)?;
            if existing > 0 {
                tx.commit()
                    .await
                    .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
                return Ok(false);
            }
            if act.destroyed_slot == DestructionSlot::AllSubjectKeys {
                sqlx::query(
                    "UPDATE public.pii_vault_retention_hold
                     SET released_at = $3
                     WHERE org_id = $1 AND subject_id = $2 AND released_at IS NULL",
                )
                .bind(&act.org_id)
                .bind(&act.subject_id)
                .bind(act.created_at)
                .execute(tx.conn())
                .await
                .map_err(map_sqlx_pii_err)?;
                sqlx::query(
                    "UPDATE public.pii_vault_subject
                     SET active_fz402_hold = FALSE, litigation_hold = FALSE
                     WHERE org_id = $1 AND id = $2 AND vault_status <> 'CRYPTO_SHREDDED'",
                )
                .bind(&act.org_id)
                .bind(&act.subject_id)
                .execute(tx.conn())
                .await
                .map_err(map_sqlx_pii_err)?;
            }
            let replay_attr = DestructionAuditAttribution::human(&act.executed_by_actor_id);
            apply_destruction_in_pg(
                tx.conn(),
                act,
                act.created_at,
                journal_payload_jcs,
                &act.operation_id,
                &replay_attr,
            )
            .await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(true)
        })
    }

    fn list_expired_subject_ids<'a>(
        &'a self,
        org_id: &'a str,
        today_utc_iso: &'a str,
    ) -> BoxFuture<'a, Result<Vec<String>, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(org_id, false).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let rows = sqlx::query(
                "SELECT s.id FROM public.pii_vault_subject s
                 WHERE s.org_id = $1
                   AND s.vault_status <> 'CRYPTO_SHREDDED'
                   AND NOT s.active_fz402_hold
                   AND NOT s.litigation_hold
                   AND s.effective_retain_until IS NOT NULL
                   AND $2 > s.effective_retain_until
                   AND NOT EXISTS (
                       SELECT 1 FROM public.pii_vault_retention_hold h
                       WHERE h.org_id = s.org_id AND h.subject_id = s.id AND h.released_at IS NULL
                   )",
            )
            .bind(org_id)
            .bind(today_utc_iso)
            .fetch_all(tx.conn())
            .await
            .map_err(map_sqlx_pii_err)?;
            let mut ids = Vec::with_capacity(rows.len());
            for r in rows {
                ids.push(r.try_get(0).map_err(map_sqlx_pii_err)?);
            }
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(ids)
        })
    }

    fn list_committed_destruction_acts<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<DestructionActRecord>, PiiVaultError>> {
        Box::pin(async move {
            let (pool, prologue) = self.resolve_pool_and_prologue(org_id, false).await?;
            let mut tx = TenantTx::begin(&pool, prologue)
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            let acts = load_committed_destruction_acts_in_conn(tx.conn(), org_id).await?;
            tx.commit()
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            Ok(acts)
        })
    }
}
