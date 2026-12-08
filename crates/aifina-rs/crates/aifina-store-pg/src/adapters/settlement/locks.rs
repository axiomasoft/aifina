//! Transaction-scoped C-order advisory locks (`T08`, `T13`, Odyssey transaction-pooler safe).

use aifina_core::ProblemDetails;
use sqlx::PgConnection;

use super::db_err;

/// Acquires `pg_advisory_xact_lock(hashtextextended($1, 0))` for each key in strict C-order.
/// Zero session-level advisory locks are ever issued.
pub(crate) async fn acquire_contract_advisory_locks(
    conn: &mut PgConnection,
    ordered_keys: &[String],
) -> Result<(), ProblemDetails> {
    for key in ordered_keys {
        sqlx::query(include_str!(
            "../../../sql/settlement/queries/advisory_xact_lock.sql"
        ))
        .bind(key)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    }
    Ok(())
}
