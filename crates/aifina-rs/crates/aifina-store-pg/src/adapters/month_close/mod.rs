//! PostgreSQL 19 transaction-bound month-close repository, migration, and query dispatch.

mod period_bridge;
mod reads;
mod repo;
mod snapshots;

pub(crate) use reads::query;

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::month_close;
use aifina_schema_gen::{DualDbDdlCompiler, month_close_tables, payroll_tables};
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool};

use crate::PgStoreError;
use crate::adapters::settlement::PgSettlementRepository;

pub(super) fn db_err(error: impl ToString) -> ProblemDetails {
    let detail = error.to_string();
    let (code, status) = if detail.contains("ERR_MONTH_CLOSE_FINALIZE_GUARD")
        || detail.contains("ERR_PBU18_RECONCILIATION_MISMATCH")
        || detail.contains("ERR_PBU18_AGGREGATE_MISMATCH")
    {
        ("aifina.ledger.pbu18_reconciliation_mismatch", 422)
    } else if detail.contains("ERR_MONTH_CLOSE_INVALID_TRANSITION")
        || detail.contains("ERR_MONTH_CLOSE_MUST_START_RUNNING")
        || detail.contains("ERR_MONTH_CLOSE_IMMUTABLE")
        || detail.contains("ERR_MONTH_CLOSE_RUN_IMMUTABLE")
        || detail.contains("ERR_CLOSE_RUN_NOT_RUNNING")
        || detail.contains("fin_month_close_active_succeeded_uq")
    {
        ("aifina.ledger.invalid_period_transition", 409)
    } else if detail.contains("ERR_PERIOD_CLOSED") || detail.contains("ERR_TAX_PERIOD_CLOSED") {
        ("aifina.ledger.period_closed", 409)
    } else if detail.contains("ERR_SEALED_BFO_IMMUTABLE") {
        ("aifina.ledger.sealed_bfo_immutable", 409)
    } else if detail.contains("ERR_LEDGER_IMMUTABLE") {
        ("aifina.ledger.immutable", 409)
    } else {
        ("aifina.ledger.storage_error", 500)
    };
    ProblemDetails::from_code(code, detail).with_status(status)
}

/// Dispatches a registered month-close write command inside the caller's admitted PG TX2.
pub async fn dispatch(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if month_close::ability(key).is_none() {
        return Ok(None);
    }
    let request_hash = jcs_sha256_hex(payload).map_err(db_err)?;
    let raw_jcs = canonicalize_jcs_string(payload).map_err(db_err)?;
    let mut repo = PgSettlementRepository::new(conn, ctx, now_ms, request_hash, idempotency);
    month_close::dispatch(&mut repo, key, &raw_jcs, now_ms).await
}

/// Dispatches month-close or host-injected payroll commands inside an admitted PG TX2.
pub async fn dispatch_or_payroll(
    handler: Option<&dyn aifina_ports::ports::payroll::PayrollCommandHandler>,
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if let Some(res) = dispatch(conn, ctx, key, payload, idempotency, now_ms).await? {
        return Ok(Some(res));
    }
    crate::adapters::payroll::dispatch(handler, conn, ctx, key, payload, idempotency, now_ms).await
}

/// Applies month-close & M1 HR Lite Data Plane tables, paired FORCE RLS, guards, and CDC triggers.
pub async fn apply_month_close_migration(pool: &PgPool) -> Result<(), PgStoreError> {
    let backend = |e: String| PgStoreError::Backend(e);
    let mut tx = pool.begin().await.map_err(|e| backend(e.to_string()))?;
    sqlx::query("SELECT pg_advisory_xact_lock(7320030701)")
        .execute(&mut *tx)
        .await
        .map_err(|e| backend(e.to_string()))?;
    for table in month_close_tables::new_tables()
        .into_iter()
        .chain(payroll_tables::new_tables())
    {
        let sql = DualDbDdlCompiler::compile_pg19(&table).map_err(|e| backend(e.to_string()))?;
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .map_err(|e| backend(e.to_string()))?;
    }
    for guards in [
        month_close_tables::PG_GUARDS,
        payroll_tables::PG_GUARDS,
        crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(guards.to_owned()))
            .execute(&mut *tx)
            .await
            .map_err(|e| backend(e.to_string()))?;
    }
    tx.commit().await.map_err(|e| backend(e.to_string()))
}
