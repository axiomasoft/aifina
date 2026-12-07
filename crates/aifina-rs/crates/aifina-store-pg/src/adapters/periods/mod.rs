//! Transaction-bound PostgreSQL 19 adapters for period locks, pinned policy, VAT and lot lineage.
pub(crate) mod admission;
pub(crate) mod amendments;
pub(crate) mod locks;
pub(crate) mod reads;
pub(crate) mod routing;

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::periods;
use serde_json::Value;

pub(crate) fn db_err(error: impl ToString) -> ProblemDetails {
    let detail = error.to_string();
    let (code, status) = if detail.contains("ERR_SEALED_BFO_IMMUTABLE") {
        ("aifina.ledger.sealed_bfo_immutable", 409)
    } else if detail.contains("ERR_PERIOD_QUARANTINE") {
        ("aifina.ledger.period_close_blocked_by_quarantine", 409)
    } else if detail.contains("ERR_VAT_MAIN_PERIOD_FILED")
        || detail.contains("ERR_PERIOD_CLOSED")
        || detail.contains("ERR_TAX_PERIOD_CLOSED")
    {
        ("aifina.ledger.period_closed", 409)
    } else if detail.contains("ERR_VAT_CONSENT_REQUIRED") {
        ("aifina.ledger.buyer_consent_required", 422)
    } else if detail.contains("ERR_VAT_SNAPSHOT_MISMATCH")
        || detail.contains("ERR_TAX_LOCK_IMMUTABLE")
        || detail.contains("ERR_AMENDMENT_SOURCE")
    {
        ("aifina.ledger.invalid_period_transition", 409)
    } else if detail.contains("I3_STORNO_OVERFLOW") {
        ("aifina.ledger.storno_overflow", 409)
    } else {
        ("aifina.ledger.storage_error", 500)
    };
    ProblemDetails::from_code(code, detail).with_status(status)
}

/// Dispatch a registered period routing, VAT adjustment, or cost-adjustment command in TX2.
pub async fn dispatch(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if periods::routing_ability(key).is_none() {
        return Ok(None);
    }
    let request_hash = jcs_sha256_hex(payload).map_err(db_err)?;
    let raw = canonicalize_jcs_string(payload).map_err(db_err)?;
    let mut repo = routing::PgPeriodRoutingRepo::new(conn, ctx, now_ms, request_hash, idempotency);
    periods::dispatch_routing(&mut repo, key, &raw, now_ms).await
}
