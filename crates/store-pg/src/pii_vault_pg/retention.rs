//! Transactional retention holds and verified destruction replay.

use super::{
    DestructionActRecord, DestructionAuditAttribution, DestructionSlot, PgPiiVaultStore,
    PiiVaultError, RetentionHoldRecord, SubjectRecord, TenantTx, VaultStatus,
    apply_destruction_in_pg, compute_release_retain_until, extend_retention_deadline,
    load_subject_state_in_conn, map_sqlx_pii_err, register_hold_in_pg, release_hold_in_pg,
};

impl PgPiiVaultStore {
    pub(super) async fn register_hold(
        &self,
        hold: &RetentionHoldRecord,
    ) -> Result<SubjectRecord, PiiVaultError> {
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
            load_subject_state_in_conn(tx.conn(), &hold.org_id, &hold.subject_id, false).await?;
        tx.commit()
            .await
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        Ok(subj)
    }

    pub(super) async fn release_hold(
        &self,
        org_id: &str,
        subject_id: &str,
        hold_id: &str,
        released_by_actor_id: &str,
        release_year: i16,
        released_at_ms: i64,
    ) -> Result<SubjectRecord, PiiVaultError> {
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
        let extended =
            extend_retention_deadline(subj_before.effective_retain_until.as_deref(), &computed)?;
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
    }

    pub(super) async fn replay_act(
        &self,
        act: &DestructionActRecord,
        journal_payload_jcs: &str,
    ) -> Result<bool, PiiVaultError> {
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
        let _ = load_subject_state_in_conn(tx.conn(), &act.org_id, &act.subject_id, true).await?;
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
    }
}
