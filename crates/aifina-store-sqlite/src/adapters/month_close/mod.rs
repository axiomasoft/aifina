//! SQLite 3.54+ STRICT transaction-bound month-close repository, migration, and query dispatch.

mod assets_repo;
pub mod confirmed;
pub mod copilot;
pub mod history;
mod ledger_facts;
mod period_bridge;
mod policy_loader;
mod reads;
mod repo;
pub mod run_snapshot;
mod snapshots;

pub use confirmed::{
    BudgetVerificationBinding, LateDocDateDecisionInput, SqliteConfirmedCloseRequest,
    SqliteConfirmedCloseResult, VerifiedBudgetRevision, compute_close_financial_fingerprint_sqlite,
    compute_close_readiness_sqlite, execute_confirmed_month_close_sqlite,
    load_receipt_v2_by_intent_key, load_receipt_v2_by_run_id, record_late_doc_date_decision,
};
pub use history::{
    LateDocPostingLinkInput, apply_month_close_history_migration, record_late_doc_posting_link,
};
pub use reads::query;
pub use run_snapshot::{
    RunDetailAccess, RunSnapshotDetail, RunSnapshotFilter, RunSourceSnapshotView,
    load_run_snapshot_by_id, load_run_snapshot_by_intent_key, query_runs_by_scope,
    require_confirmed_run_snapshot_by_id,
};

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::month_close;
use aifina_schema_gen::{DualDbDdlCompiler, month_close_tables, payroll_tables};
use futures_util::FutureExt;
use rusqlite::Connection;
use serde_json::Value;

use crate::adapters::settlement::SqliteSettlementRepository;
use crate::standalone_db_opener::SqliteOpenError;

pub(super) fn db_err(error: impl ToString) -> ProblemDetails {
    let detail = error.to_string();
    let (code, status) = if detail.contains("ERR_MONTH_CLOSE_FINALIZE_GUARD")
        || detail.contains("ERR_MONTH_CLOSE_PRECHECK_INCOMPLETE")
        || detail.contains("ERR_MONTH_CLOSE_STAGES_INCOMPLETE")
        || detail.contains("ERR_MONTH_CLOSE_VAT170_MISSING")
        || detail.contains("ERR_MONTH_CLOSE_REFORMATION_MISSING")
        || detail.contains("ERR_MONTH_CLOSE_PERIOD_NOT_SOFT_CLOSED")
        || detail.contains("ERR_MONTH_CLOSE_PNL_UNCLOSED")
        || detail.contains("ERR_MONTH_CLOSE_REFORMATION_UNCLOSED")
        || detail.contains("ERR_PBU18_RECONCILIATION_MISMATCH")
        || detail.contains("ERR_PBU18_AGGREGATE_MISMATCH")
    {
        ("aifina.ledger.pbu18_reconciliation_mismatch", 422)
    } else if detail.contains("ERR_MONTH_CLOSE_INVALID_TRANSITION")
        || detail.contains("ERR_MONTH_CLOSE_MUST_START_RUNNING")
        || detail.contains("ERR_MONTH_CLOSE_IMMUTABLE")
        || detail.contains("ERR_MONTH_CLOSE_RUN_IMMUTABLE")
        || detail.contains("ERR_CLOSE_RUN_NOT_RUNNING")
        || detail.contains("ERR_CLOSE_RUN_NOT_FOUND")
        || detail.contains("ERR_CLOSE_PREDECESSOR_SELF")
        || detail.contains("ERR_CLOSE_PREDECESSOR_MISMATCH")
        || detail.contains("ERR_CLOSE_PREDECESSOR_INVALID_STATUS")
        || detail.contains("ERR_CLOSE_RECEIPT_RUN_MISMATCH")
        || detail.contains("ERR_CLOSE_RUN_SCOPE_MISMATCH")
        || detail.contains("ERR_LATE_DECISION_SCOPE_MISMATCH")
        || detail.contains("ERR_LATE_POSTING_REUSES_D1_KEY")
        || detail.contains("ERR_LATE_DECISION_DIGEST_MISMATCH")
        || detail.contains("ERR_LATE_DECISION_NOT_POSTABLE")
        || detail.contains("ERR_LATE_PERIOD_MISMATCH")
        || detail.contains("ERR_LATE_AMOUNT_MISMATCH")
        || detail.contains("ERR_WORM_IMMUTABLE")
        || detail.contains("fin_month_close_active_succeeded_uq")
        || detail.contains("fin_month_close_attempt_key_uq")
        || detail.contains("fin_month_close_attempt_run_uq")
        || detail.contains("fin_late_doc_decision_intent_uq")
        || detail.contains("fin_late_doc_posting_intent_uq")
        || detail.contains("fin_late_doc_posting_part_uq")
        || detail.contains("UNIQUE constraint failed: fin_month_close_run")
        || detail.contains("UNIQUE constraint failed: fin_month_close_attempt_receipt")
        || detail.contains("UNIQUE constraint failed: fin_late_doc_date_decision")
        || detail.contains("UNIQUE constraint failed: fin_late_doc_posting_link")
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
    aifina_core::problem_from_code(code, detail).with_status(status)
}

/// Dispatches a registered month-close write command inside the caller's active `BEGIN IMMEDIATE` TX.
pub fn dispatch(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
    license_admission_epoch: Option<i64>,
) -> Result<Option<String>, ProblemDetails> {
    if month_close::ability(key).is_none() {
        return Ok(None);
    }
    if conn.is_autocommit() {
        return Err(db_err(
            "month-close write requires an active BEGIN IMMEDIATE transaction",
        ));
    }
    let request_hash = jcs_sha256_hex(payload).map_err(db_err)?;
    let raw_jcs = canonicalize_jcs_string(payload).map_err(db_err)?;
    let mut repo = SqliteSettlementRepository::new(conn, ctx, now_ms, request_hash, idempotency)
        .with_license_admission_epoch(license_admission_epoch);
    let result = month_close::dispatch(&mut repo, key, &raw_jcs, now_ms)
        .now_or_never()
        .ok_or_else(|| db_err("SQLite month-close operation yielded"))??;
    if let Some(raw) = &result {
        let receipt: Value = serde_json::from_str(raw).map_err(db_err)?;
        let agg = receipt["closeRunId"]
            .as_str()
            .unwrap_or(ctx.org_id.as_str());
        conn.execute(
            include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
            rusqlite::params![
                ctx.org_id.as_str(),
                ctx.correlation_id.as_str(),
                now_ms,
                idempotency,
                key,
                agg,
                raw
            ],
        )
        .map_err(db_err)?;
    }
    Ok(result)
}

/// Dispatches month-close or host-injected payroll commands inside an active SQLite TX.
#[expect(
    clippy::too_many_arguments,
    reason = "TX dispatcher carries connection, tenant context, command envelope, and admitted license epoch"
)]
pub fn dispatch_or_payroll(
    handler: Option<&dyn aifina_ports::ports::payroll::PayrollCommandHandler>,
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
    license_admission_epoch: Option<i64>,
) -> Result<Option<String>, ProblemDetails> {
    if let Some(res) = dispatch(
        conn,
        ctx,
        key,
        payload,
        idempotency,
        now_ms,
        license_admission_epoch,
    )? {
        return Ok(Some(res));
    }
    crate::adapters::payroll::dispatch(handler, conn, ctx, key, payload, idempotency, now_ms)
}

/// Applies month-close & M1 HR Lite SQLite STRICT tables, FKs, and guards idempotently.
pub fn apply_month_close_migration(conn: &Connection) -> Result<(), SqliteOpenError> {
    let err = SqliteOpenError::Backend;
    let tables: Vec<_> = month_close_tables::new_tables()
        .into_iter()
        .chain(payroll_tables::new_tables())
        .chain(aifina_schema_gen::asset_tables::tables())
        .collect();
    for table in &tables {
        let sql =
            DualDbDdlCompiler::compile_sqlite_strict(table).map_err(|e| err(e.to_string()))?;
        conn.execute_batch(&sql).map_err(|e| err(e.to_string()))?;
    }
    super::schema_upgrade::install_cdc_if_enabled(conn, tables.iter().map(|spec| spec.name))
        .map_err(|e| err(e.to_string()))?;
    super::lease::migrate(conn)?;
    let missing:bool = conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM pragma_table_info('fa_depreciation_entry') WHERE name='recorded_at')",[],|row|row.get(0)).map_err(|e|err(e.to_string()))?;
    if missing {
        conn.execute_batch("ALTER TABLE fa_depreciation_entry ADD COLUMN recorded_at INTEGER")
            .map_err(|e| err(e.to_string()))?;
    }
    conn.execute_batch(month_close_tables::SQLITE_GUARDS)
        .map_err(|e| err(e.to_string()))?;
    conn.execute_batch(payroll_tables::SQLITE_GUARDS)
        .map_err(|e| err(e.to_string()))?;
    Ok(())
}
