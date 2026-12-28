//! PostgreSQL 19 transaction-bound settlement repository, advisory locking, migration, and queries.

pub mod advance_lock;
mod codec;
pub mod deal_reads;
mod fx;
mod journal_bridge;
pub(crate) mod locks;
mod migration;
mod reads;
mod repo_helpers;
mod repository;
pub mod subscription;

pub use migration::apply_settlement_migration;
pub(crate) use reads::query;
pub(crate) use repository::PgSettlementRepository;

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::settlement;
use aifina_ledger::application::settlement_commands::SettlementConfig;
use serde_json::Value;

pub(super) fn db_err(error: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.ledger.storage_error", error.to_string()).with_status(500)
}

fn pg_err(error: sqlx::Error) -> ProblemDetails {
    match error.as_database_error() {
        Some(db) => pg_problem(db.code().as_deref(), db.constraint(), db.message()),
        None => pg_problem(None, None, ""),
    }
}

fn pg_problem(state: Option<&str>, constraint: Option<&str>, message: &str) -> ProblemDetails {
    // Trigger identifiers are authored by our SQL migrations. Server-generated
    // messages are localized and may contain private row data.
    let tag = message.split([':', ' ']).next().unwrap_or_default();
    let (code, status) = match (state, constraint, tag) {
        (Some("55P03" | "40P01"), _, _) => ("aifina.ledger.lock_timeout", 409),
        (_, Some("fin_settlement_batch_reversal_uq"), _) => {
            ("aifina.ledger.batch_already_unallocated", 409)
        }
        (
            _,
            Some(
                "fin_fx_reval_open_item_source_uq"
                | "fin_fx_reval_spot_source_uq"
                | "fin_fx_reval_reversal_uq"
                | "sync_outbox_kudir_source_uq"
                | "excl_fin_contract_fx_rule_active_slice",
            ),
            _,
        )
        | (_, _, "ERR_FX_STALE_OPEN_ITEM_BASE") => ("aifina.ledger.fx_conflict", 409),
        (_, _, "ERR_STORNO_REQUIRES_UNALLOCATION") => {
            ("aifina.ledger.storno_requires_unallocation", 409)
        }
        (_, _, "ERR_LEDGER_IMMUTABLE") => ("aifina.ledger.immutable", 409),
        (_, _, "ERR_NON_MONETARY_REVAL_FORBIDDEN") => {
            ("aifina.ledger.non_monetary_reval_forbidden", 422)
        }
        (_, _, "ERR_SETTLEMENT_BATCH_SEALED") => ("aifina.ledger.batch_sealed", 409),
        (_, _, "ERR_SETTLEMENT_IMBALANCE") => ("aifina.ledger.settlement_imbalance", 422),
        (_, _, "ERR_AGENCY_OWN_NETTING_FORBIDDEN") => {
            ("aifina.ledger.agency_netting_forbidden", 422)
        }
        (_, _, "ERR_SETTLEMENT_FX_BASIS_REQUIRED") => ("aifina.ledger.fx_basis_required", 422),
        (
            _,
            _,
            "ERR_SETTLEMENT_MIN_LEGS"
            | "ERR_SETTLEMENT_LEG_MISMATCH"
            | "ERR_SETTLEMENT_LEG_SEQUENCE"
            | "ERR_UNALLOCATION_SIGN"
            | "ERR_CLEARING_SIGN",
        ) => ("aifina.ledger.invalid_settlement_batch", 422),
        (_, _, "ERR_PERIOD_CLOSED" | "ERR_TAX_PERIOD_CLOSED") => {
            ("aifina.ledger.period_closed", 409)
        }
        (_, _, "I3_STORNO_OVERFLOW") => ("aifina.ledger.storno_overflow", 409),
        (_, _, "ERR_STORNO_ANALYTIC_MISMATCH") => ("aifina.ledger.storno_analytic_mismatch", 422),
        _ => ("aifina.ledger.storage_error", 500),
    };
    aifina_core::problem_from_code(code, "Settlement database operation failed").with_status(status)
}

/// Dispatches a registered settlement command inside the caller's admitted PostgreSQL TX2.
pub async fn dispatch(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if settlement::ability(key).is_none() {
        return Ok(None);
    }
    if matches!(
        key,
        "ledger.fx.revalue"
            | "ledger.fx.convert"
            | "settlement.payment.post"
            | "settlement.batch.unallocate"
            | "settlement.tripartite.net"
            | "settlement.invoice.post"
            | "settlement.item.write_off"
    ) {
        aifina_bridges::finbridge::lock_close(
            &mut crate::adapters::tax::transaction::Transaction(conn),
            ctx.org_id.as_str(),
        )
        .await?;
    }
    let config = SettlementConfig::new(1000, 5_000)?;
    let request_hash = jcs_sha256_hex(payload).map_err(db_err)?;
    let raw_jcs = canonicalize_jcs_string(payload).map_err(db_err)?;
    let ru_coord =
        crate::adapters::ru_vat::load_optional_ru_coordinator(conn, ctx.org_id.as_str()).await?;
    let mut repo = PgSettlementRepository::new(conn, ctx, now_ms, request_hash, idempotency);
    let result = if let Some(ref vat) = ru_coord {
        settlement::dispatch_with_fx_and_coordinator(&mut repo, vat, key, &raw_jcs, now_ms, config)
            .await
    } else {
        settlement::dispatch_with_fx(&mut repo, key, &raw_jcs, now_ms, config).await
    }?;
    if key == "settlement.payment.post"
        && let Some(raw) = &result
    {
        advance_lock::write(&mut repo, &raw_jcs, raw).await?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::pg_problem;

    #[test]
    fn lock_conflicts_and_concurrent_rule_overlap_are_409_not_500() {
        for (state, constraint, code) in [
            ("40P01", None, "aifina.ledger.lock_timeout"),
            ("55P03", None, "aifina.ledger.lock_timeout"),
            (
                "23P01",
                Some("excl_fin_contract_fx_rule_active_slice"),
                "aifina.ledger.fx_conflict",
            ),
        ] {
            let problem = pg_problem(Some(state), constraint, "localized database message");
            assert_eq!(problem.status, 409);
            assert_eq!(problem.code, code);
        }
        assert_eq!(pg_problem(None, None, "connection reset").status, 500);
    }
}
