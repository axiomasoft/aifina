//! Transaction-bound SQLite 3.54+ STRICT adapters for period locks, pinned policy, VAT and lot lineage.
pub(crate) mod admission;
pub(crate) mod amendments;
pub mod late_decisions;
pub(crate) mod locks;
pub(crate) mod reads;
pub(crate) mod routing;

pub use late_decisions::{
    LATE_DOC_DECIDE_CMD, LATE_DOC_POST_CMD, LateDecisionIntakeGate,
    execute_post_late_document_with_decision_sqlite, execute_record_late_date_decision_sqlite,
    load_late_date_decision_by_intent_key, read_late_posting_by_intent_key,
    read_late_posting_link_by_external_part,
};

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::periods;
use futures_util::FutureExt;
use serde_json::Value;

pub(crate) use periods::storage::storage_problem as db_err;

/// Dispatch a registered period routing, VAT adjustment, or cost-adjustment command in `LocalImmediateTx`.
pub fn dispatch(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if periods::routing_ability(key).is_none() {
        return Ok(None);
    }
    if conn.is_autocommit() {
        return Err(db_err(
            "period write requires an active receipt transaction",
        ));
    }
    let request_hash = jcs_sha256_hex(payload).map_err(db_err)?;
    let raw = canonicalize_jcs_string(payload).map_err(db_err)?;
    let mut repo =
        routing::SqlitePeriodRoutingRepo::new(conn, ctx, now_ms, request_hash, idempotency);
    let result = periods::dispatch_routing(&mut repo, key, &raw, now_ms)
        .now_or_never()
        .ok_or_else(|| db_err("SQLite period operation yielded"))??;
    if let Some(ref receipt_jcs) = result {
        let parsed: Value = serde_json::from_str(receipt_jcs).map_err(db_err)?;
        let aggregate = parsed
            .get("entryId")
            .or_else(|| parsed.get("consentId"))
            .or_else(|| parsed.get("cancellationId"))
            .or_else(|| parsed.get("linkId"))
            .or_else(|| parsed.get("lotId"))
            .and_then(Value::as_str)
            .unwrap_or(ctx.org_id.as_str());
        conn.execute(
            include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
            rusqlite::params![
                ctx.org_id.as_str(),
                ctx.correlation_id.as_str(),
                now_ms,
                idempotency,
                key,
                aggregate,
                receipt_jcs
            ],
        )
        .map_err(db_err)?;
    }
    Ok(result)
}
