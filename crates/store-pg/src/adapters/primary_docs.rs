//! Primary graph and ledger effects on the admitted TenantTx connection.
use super::{metadata::Repository, tax::transaction::Transaction};
pub use docs::storage::command_ability;
use docs::transaction::PrimaryTransaction;
use kernel::{ProblemDetails, TenantCtx};

impl PrimaryTransaction for Repository<'_> {
    const POSTGRES: bool = true;
    fn data(&mut self) -> impl tax::ports::TaxStorePort {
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
    docs::transaction::command(&mut repo, ctx, key, payload, idempotency).await
}
