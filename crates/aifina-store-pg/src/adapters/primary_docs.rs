//! Primary graph and ledger effects on the admitted TenantTx connection.
use super::{metadata::Repository, tax::transaction::Transaction};
use aifina_core::{ProblemDetails, TenantCtx};
pub use aifina_docs::storage::command_ability;
use aifina_docs::transaction::PrimaryTransaction;

impl PrimaryTransaction for Repository<'_> {
    const POSTGRES: bool = true;
    fn data(&mut self) -> impl aifina_tax::ports::TaxStorePort {
        Transaction(self.conn)
    }
    fn writer_node(&self) -> Result<String, ProblemDetails> {
        Ok("MAIN".into())
    }
}
pub(super) async fn command(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &str,
    idempotency: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let mut repo = Repository {
        conn,
        ctx,
        now,
        sandbox: crate::current_pg_sandbox_mode(),
    };
    if repo.sandbox {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "primary documents require a live organization",
        )
        .with_status(403));
    }
    aifina_docs::transaction::command(&mut repo, ctx, key, payload, idempotency).await
}
