//! Primary graph and ledger effects on the admitted LocalImmediateTx connection.
use super::{metadata::Repository, tax::transaction::Transaction};
pub use docs::storage::command_ability;
use docs::transaction::PrimaryTransaction;
use kernel::{ProblemDetails, TenantCtx};

impl PrimaryTransaction for Repository<'_> {
    const POSTGRES: bool = false;
    fn data(&mut self) -> impl tax::ports::TaxStorePort {
        Transaction(self.conn)
    }
    fn writer_node(&self) -> Result<String, ProblemDetails> {
        self.writer_node()
    }
}
pub(super) async fn command(
    conn: &rusqlite::Connection,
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
        sandbox: false,
    };
    docs::transaction::command(&mut repo, ctx, key, payload, idempotency).await
}
