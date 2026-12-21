//! Local receipt handling and posting for confirmed documents.
pub mod lease;
use aifina_core::{ProblemDetails, TenantCtx};
pub use aifina_docs::adapters::hitl::*;

/// Apply using the native writer's active BEGIN IMMEDIATE transaction.
pub fn sqlite(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    action: &Action,
    key: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    use futures_util::FutureExt;
    if conn.is_autocommit() {
        return Err(invalid("active writer transaction required"));
    }
    if let Some(payload) = apply(
        &mut super::tax::transaction::Transaction(conn),
        ctx,
        action,
        now,
        key,
        false,
    )
    .now_or_never()
    .ok_or_else(|| invalid("SQLite transaction yielded"))?
    .map_err(sqlite_error)?
    {
        let payload_value: serde_json::Value = serde_json::from_str(&payload).map_err(invalid)?;
        super::metadata::dispatch(
            conn,
            ctx,
            "doc.primary.post",
            &payload_value,
            key,
            now,
            false,
        )?;
    }
    Ok(())
}

// BEFORE INSERT runs even for ON CONFLICT DO NOTHING. Both SQLite hosts must
// treat an immutable (tainted or foreign) session as an authorization failure.
fn sqlite_error(error: ProblemDetails) -> ProblemDetails {
    if error.code == "aifina.tax.storage_error" && error.detail == "ERR_SESSION_IMMUTABLE" {
        denied()
    } else {
        error
    }
}

#[test]
fn only_immutable_session_storage_errors_are_denied() {
    use aifina_tax::adapters::storage::failure;
    assert_eq!(sqlite_error(failure("ERR_SESSION_IMMUTABLE")), denied());
    for other in [
        failure("ERR_SESSION_IMMUTABLE: unexpected detail"),
        invalid("ERR_SESSION_IMMUTABLE"),
    ] {
        assert_eq!(sqlite_error(other.clone()), other);
    }
}
