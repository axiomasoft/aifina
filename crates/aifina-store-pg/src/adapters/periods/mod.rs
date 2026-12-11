//! Transaction-bound PostgreSQL 19 adapters for period locks, pinned policy, VAT and lot lineage.
pub(crate) mod admission;
pub(crate) mod amendments;
pub(crate) mod locks;
pub(crate) mod reads;
pub(crate) mod routing;

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::periods;
use serde_json::Value;

pub(crate) use periods::storage::storage_problem as db_err;

fn sql_error(error: sqlx::Error) -> ProblemDetails {
    match error.as_database_error() {
        Some(database) => db_err(database.message()),
        None => db_err(error),
    }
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
