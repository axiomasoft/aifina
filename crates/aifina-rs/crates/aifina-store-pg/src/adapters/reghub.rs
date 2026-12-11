//! PostgreSQL 19 `TenantTx` adapter for `RegHub` `plg_module_epoch` (`GREATEST`) and
//! `work_step_log` Barrier-4 parking & reconciliation.

use aifina_core::OrgId;
use aifina_reghub::{
    KillReason, ModuleEpochRecord, ModuleEpochState, RegHubStoreError, WorkStepParkSummary,
    WorkStepState,
};
use sqlx::Row;

use crate::tenant_tx::{TenantTx, map_sqlx_error};

/// Monotonic `plg_module_epoch` upsert preserving sticky `SECURITY_REVOKED` (`GREATEST`).
pub const UPSERT_MODULE_EPOCH_PG_SQL: &str = "\
INSERT INTO public.plg_module_epoch (module_id, generation, state, reason, updated_at_ms)
VALUES ($1, $2, $3, $4, $5) ON CONFLICT (module_id) DO UPDATE SET
    generation = GREATEST(public.plg_module_epoch.generation, EXCLUDED.generation),
    state = CASE WHEN public.plg_module_epoch.state = 'SECURITY_REVOKED' THEN 'SECURITY_REVOKED' ELSE EXCLUDED.state END,
    reason = CASE WHEN public.plg_module_epoch.state = 'SECURITY_REVOKED' THEN 'SECURITY_REVOKED' ELSE EXCLUDED.reason END,
    updated_at_ms = EXCLUDED.updated_at_ms
RETURNING generation, state, reason, updated_at_ms";

/// Monotonically advances `plg_module_epoch.generation` inside `tx` (`GREATEST`).
pub async fn advance_module_epoch(
    tx: &mut TenantTx<'_>,
    module_id: &str,
    min_gen: u64,
    state: ModuleEpochState,
    reason: Option<KillReason>,
    ts: i64,
) -> Result<ModuleEpochRecord, RegHubStoreError> {
    let gen_i64 = i64::try_from(min_gen.max(1))
        .map_err(|_| RegHubStoreError::ConstraintViolation("generation overflow".into()))?;
    let org_id = tx.org_id().to_owned();
    let row = sqlx::query(UPSERT_MODULE_EPOCH_PG_SQL)
        .bind(module_id)
        .bind(gen_i64)
        .bind(state.as_str())
        .bind(reason.map_or("NONE", KillReason::as_str))
        .bind(ts)
        .fetch_one(tx.conn())
        .await
        .map_err(|e| RegHubStoreError::Backend(map_sqlx_error(e, &org_id).to_string()))?;
    let be = |e: sqlx::Error| RegHubStoreError::Backend(e.to_string());
    Ok(ModuleEpochRecord {
        module_id: module_id.to_owned(),
        generation: u64::try_from(row.try_get::<i64, _>("generation").map_err(be)?).unwrap_or(1),
        state: ModuleEpochState::from_db_str(&row.try_get::<String, _>("state").map_err(be)?),
        reason: KillReason::from_db_str(&row.try_get::<String, _>("reason").map_err(be)?),
        updated_at_ms: row.try_get("updated_at_ms").map_err(be)?,
    })
}

/// Parks `PREPARED -> PARKED_BY_KILL_SWITCH` (freezing `attempt_count`) and `SENT -> PARKED_IN_DOUBT`.
pub async fn park_module_work_steps(
    tx: &mut TenantTx<'_>,
    org_id: &OrgId,
    module_id: &str,
    ts: i64,
) -> Result<WorkStepParkSummary, RegHubStoreError> {
    let org_s = org_id.to_string();
    let parked_prepared = sqlx::query(
        "UPDATE public.work_step_log SET state = 'PARKED_BY_KILL_SWITCH', updated_at_ms = $3 WHERE org_id = $1 AND module_id = $2 AND state = 'PREPARED'",
    )
    .bind(&org_s).bind(module_id).bind(ts).execute(tx.conn()).await
    .map_err(|e| RegHubStoreError::Backend(map_sqlx_error(e, &org_s).to_string()))?
    .rows_affected();
    let parked_in_doubt = sqlx::query(
        "UPDATE public.work_step_log SET state = 'PARKED_IN_DOUBT', updated_at_ms = $3 WHERE org_id = $1 AND module_id = $2 AND state = 'SENT'",
    )
    .bind(&org_s).bind(module_id).bind(ts).execute(tx.conn()).await
    .map_err(|e| RegHubStoreError::Backend(map_sqlx_error(e, &org_s).to_string()))?
    .rows_affected();
    Ok(WorkStepParkSummary {
        parked_prepared,
        parked_in_doubt,
    })
}

/// Reconciles a `PARKED_IN_DOUBT` step inside `TenantTx` via `outbound_idem_key`.
pub async fn reconcile_work_step_in_doubt(
    tx: &mut TenantTx<'_>,
    org_id: &OrgId,
    idem: &str,
    acked: bool,
    revoked_shas: &[&str],
    ts: i64,
) -> Result<WorkStepState, RegHubStoreError> {
    let org_s = org_id.to_string();
    let row = sqlx::query("SELECT state, payload_origin_release_sha FROM public.work_step_log WHERE org_id = $1 AND outbound_idem_key = $2")
        .bind(&org_s).bind(idem).fetch_optional(tx.conn()).await
        .map_err(|e| RegHubStoreError::Backend(map_sqlx_error(e, &org_s).to_string()))?
        .ok_or_else(|| RegHubStoreError::NotFound(idem.to_owned()))?;
    let state: String = row
        .try_get("state")
        .map_err(|e| RegHubStoreError::Backend(e.to_string()))?;
    let sha: String = row
        .try_get("payload_origin_release_sha")
        .map_err(|e| RegHubStoreError::Backend(e.to_string()))?;
    if state != WorkStepState::ParkedInDoubt.as_str() {
        return Err(RegHubStoreError::ReconciliationBlocked(format!(
            "state {state}"
        )));
    }
    if revoked_shas.iter().any(|s| s.eq_ignore_ascii_case(&sha)) {
        return Err(RegHubStoreError::ReconciliationBlocked(format!(
            "revoked {sha}"
        )));
    }
    let next = if acked {
        WorkStepState::Acked
    } else {
        WorkStepState::Prepared
    };
    sqlx::query("UPDATE public.work_step_log SET state = $3, updated_at_ms = $4 WHERE org_id = $1 AND outbound_idem_key = $2")
        .bind(&org_s).bind(idem).bind(next.as_str()).bind(ts).execute(tx.conn()).await
        .map_err(|e| RegHubStoreError::Backend(map_sqlx_error(e, &org_s).to_string()))?;
    Ok(next)
}
