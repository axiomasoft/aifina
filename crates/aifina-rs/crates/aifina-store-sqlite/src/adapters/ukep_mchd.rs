//! Commit a previously verified signature on the current fenced writer.
use super::tax::transaction::Transaction;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_pack_ru_connector::ukep;
use futures_util::FutureExt;
use rusqlite::Connection;
use serde_json::Value;
pub(crate) fn command(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    now: i64,
) -> Result<String, ProblemDetails> {
    ukep::command(&mut Transaction(conn), ctx, key, payload, now)
        .now_or_never()
        .ok_or_else(|| aifina_tax::adapters::storage::failure("SQLite signing command yielded"))?
}
