//! Real PostgreSQL 19.0 (`TenantTx` + Paired `FORCE RLS` + `SELECT ... FOR UPDATE`)
//! implementation of [`aifina_org::pii_vault::PiiVaultStore`].

mod storage;
pub use storage::PgPiiVaultStore;
pub use storage::insert_person_party_and_subject_bundle_in_tx;

pub(crate) mod mutations;
mod queries;
mod retention;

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

impl PiiVaultStore<aifina_org::pii_vault::Ru152FzProfile> for PgPiiVaultStore {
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
        Box::pin(self.register_hold(hold))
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
        Box::pin(self.release_hold(
            org_id,
            subject_id,
            hold_id,
            released_by_actor_id,
            release_year,
            released_at_ms,
        ))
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
            mutations::check_hr_destruction_hold_in_pg(
                tx.conn(),
                org_id,
                subject_id,
                today_utc_iso,
            )
            .await?;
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
        Box::pin(self.replay_act(act, journal_payload_jcs))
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
