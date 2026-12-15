//! SQLite 3.54+ STRICT transaction-bound settlement repository, migration, authorizer, and queries.

pub mod advance_lock;
mod codec;
mod fx;
mod journal_bridge;
pub(crate) mod locks;
mod migration;
mod reads;
mod repo_helpers;
mod repository;

pub use migration::{apply_settlement_migration, install_connection_authorizer};
pub(crate) fn migration_scope_guard() -> migration::MigrationScopeGuard {
    migration::MigrationScopeGuard::enter()
}
pub(crate) use reads::query;
pub(crate) use repository::SqliteSettlementRepository;

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::settlement;
use aifina_ledger::application::settlement_commands::SettlementConfig;
use futures_util::FutureExt;
use rusqlite::Connection;
use serde_json::Value;

pub(super) fn db_err(error: impl ToString) -> ProblemDetails {
    let detail = error.to_string();
    let (code, status) = if detail.contains("ERR_STORNO_REQUIRES_UNALLOCATION") {
        ("aifina.ledger.storno_requires_unallocation", 409)
    } else if detail.contains("ERR_LEDGER_IMMUTABLE") {
        ("aifina.ledger.immutable", 409)
    } else if detail.contains("ERR_NON_MONETARY_REVAL_FORBIDDEN") {
        ("aifina.ledger.non_monetary_reval_forbidden", 422)
    } else if detail.contains("ERR_FX_STALE_OPEN_ITEM_BASE")
        || detail.contains("fin_fx_reval_open_item_source_uq")
        || detail.contains("fin_fx_reval_spot_source_uq")
        || detail.contains("fin_fx_reval_reversal_uq")
        || detail.contains("sync_outbox_kudir_source_uq")
        || detail.contains("UNIQUE constraint failed: fin_fx_revaluation")
        || detail.contains("UNIQUE constraint failed: sync_outbox")
    {
        ("aifina.ledger.fx_conflict", 409)
    } else if detail.contains("ERR_SETTLEMENT_BATCH_SEALED") {
        ("aifina.ledger.batch_sealed", 409)
    } else if detail.contains("ERR_SETTLEMENT_IMBALANCE") {
        ("aifina.ledger.settlement_imbalance", 422)
    } else if detail.contains("ERR_AGENCY_OWN_NETTING_FORBIDDEN") {
        ("aifina.ledger.agency_netting_forbidden", 422)
    } else if detail.contains("ERR_SETTLEMENT_FX_BASIS_REQUIRED") {
        ("aifina.ledger.fx_basis_required", 422)
    } else if detail.contains("ERR_SETTLEMENT_MIN_LEGS")
        || detail.contains("ERR_SETTLEMENT_LEG_MISMATCH")
        || detail.contains("ERR_SETTLEMENT_LEG_SEQUENCE")
        || detail.contains("ERR_UNALLOCATION_SIGN")
        || detail.contains("ERR_CLEARING_SIGN")
    {
        ("aifina.ledger.invalid_settlement_batch", 422)
    } else if detail.contains("ERR_PERIOD_CLOSED") || detail.contains("ERR_TAX_PERIOD_CLOSED") {
        ("aifina.ledger.period_closed", 409)
    } else if detail.contains("I3_STORNO_OVERFLOW") {
        ("aifina.ledger.storno_overflow", 409)
    } else if detail.contains("ERR_STORNO_ANALYTIC_MISMATCH") {
        ("aifina.ledger.storno_analytic_mismatch", 422)
    } else if detail.contains("fin_settlement_batch_reversal_uq")
        || detail.contains("UNIQUE constraint failed: fin_settlement_batch")
    {
        ("aifina.ledger.batch_already_unallocated", 409)
    } else {
        ("aifina.ledger.storage_error", 500)
    };
    aifina_core::problem_from_code(code, detail).with_status(status)
}

/// Dispatches a registered settlement command inside the caller's active `BEGIN IMMEDIATE` TX.
pub fn dispatch(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if settlement::ability(key).is_none() {
        return Ok(None);
    }
    if conn.is_autocommit() {
        return Err(db_err(
            "settlement write requires an active BEGIN IMMEDIATE transaction",
        ));
    }
    let config = SettlementConfig::new(1000, 5_000)?;
    let request_hash = jcs_sha256_hex(payload).map_err(db_err)?;
    if key == "settlement.payment.post"
        && let Some(receipt) = advance_lock::replay(conn, ctx, idempotency, &request_hash)?
    {
        return Ok(Some(receipt));
    }
    let raw_jcs = canonicalize_jcs_string(payload).map_err(db_err)?;
    let ru_coord =
        crate::adapters::ru_vat::load_optional_ru_coordinator(conn, ctx.org_id.as_str())?;
    let mut repo = SqliteSettlementRepository::new(conn, ctx, now_ms, request_hash, idempotency);
    let fut = if let Some(ref vat) = ru_coord {
        settlement::dispatch_with_fx_and_coordinator(&mut repo, vat, key, &raw_jcs, now_ms, config)
            .now_or_never()
    } else {
        settlement::dispatch_with_fx(&mut repo, key, &raw_jcs, now_ms, config).now_or_never()
    };
    let result = fut.ok_or_else(|| db_err("SQLite settlement operation yielded"))??;
    if let Some(raw) = &result {
        if key == "settlement.payment.post" {
            advance_lock::write(&mut repo, &raw_jcs, raw, advance_lock::signing_key)
                .now_or_never()
                .ok_or_else(|| db_err("SQLite payment projection yielded"))??;
        }
        let receipt: Value = serde_json::from_str(raw).map_err(db_err)?;
        let entry = receipt["entryId"].as_str().unwrap_or(ctx.org_id.as_str());
        conn.execute(
            include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
            rusqlite::params![
                ctx.org_id.as_str(),
                ctx.correlation_id.as_str(),
                now_ms,
                idempotency,
                key,
                entry,
                raw
            ],
        )
        .map_err(db_err)?;
    }
    Ok(result)
}

#[cfg(test)]
mod read_tests;
