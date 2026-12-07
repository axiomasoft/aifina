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
