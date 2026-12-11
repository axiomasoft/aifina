//! Issue entry-bound permissions on the active tenant transaction.
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::domain::journal::sealed::SealedGroup;
pub(crate) async fn admit(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    group: &SealedGroup,
) -> Result<(), ProblemDetails> {
    aifina_ledger::adapters::periods::authorize_override(ctx)?;
    sqlx::query("SELECT axioma.admit_soft_post($1)")
        .bind(group.id.as_str())
        .execute(conn)
        .await
        .map_err(|e| {
            ProblemDetails::from_code("aifina.ledger.soft_admission_failed", e.to_string())
        })?;
    Ok(())
}

/// Check the run and its fiscal period for each month-close entry before its journal seal.
pub(crate) async fn admit_close_run_entries(
    conn: &mut sqlx::PgConnection,
    group: &SealedGroup,
) -> Result<(), ProblemDetails> {
    for (run, book, month, entry) in aifina_ledger::adapters::periods::close_run_entries(group) {
        sqlx::query("SELECT axioma.admit_close_run_entry($1, $2, $3, $4)")
            .bind(run)
            .bind(book)
            .bind(month)
            .bind(entry)
            .execute(&mut *conn)
            .await
            .map_err(super::sql_error)?;
    }
    Ok(())
}
