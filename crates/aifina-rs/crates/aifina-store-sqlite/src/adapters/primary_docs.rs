//! Primary graph and ledger effects on the admitted LocalImmediateTx connection.
use super::{metadata::Repository, tax::transaction::Transaction};
use aifina_core::{ProblemDetails, TenantCtx};
pub use aifina_docs::storage::command_ability;
use aifina_docs::transaction::PrimaryTransaction;

impl PrimaryTransaction for Repository<'_> {
    const POSTGRES: bool = false;
    fn data(&mut self) -> impl aifina_tax::ports::TaxStorePort {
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
    aifina_docs::transaction::command(&mut repo, ctx, key, payload, idempotency).await
}
