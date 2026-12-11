//! Commit a previously verified signature on the current fenced writer.
use super::tax::transaction::Transaction;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_store_sqlite::engines::ukep;
use serde_json::Value;
use sqlx::PgConnection;
pub(crate) async fn command(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    now: i64,
) -> Result<String, ProblemDetails> {
    if crate::current_pg_sandbox_mode() {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "signing requires a live organization",
        )
        .with_status(403));
    }
    ukep::command(&mut Transaction(conn), ctx, key, payload, now).await
}
