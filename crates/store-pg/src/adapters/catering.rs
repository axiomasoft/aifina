//! Enlist the scoped metadata repository in the current fenced tenant transaction
//! for catering shift, stock ingestion, and `PENDING_VALUATION -> POSTED` valuation writes.
use super::metadata::Repository;
use kernel::{ProblemDetails, TenantCtx};
use ports::{CommandEnvelope, CommandReceipt};
use store_sqlite::adapters::catering::{Admission, write};
pub(super) async fn apply(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    a: &Admission,
    now: i64,
) -> Result<CommandReceipt, ProblemDetails> {
    let mut repo = Repository {
        conn,
        ctx,
        now,
        sandbox: false,
    };
    write(&mut repo, ctx, cmd, a, now).await
}
impl store_sqlite::adapters::catering::CateringTransaction for Repository<'_> {
    fn coa(&mut self) -> impl ledger::ports::coa::CoaRepository {
        super::coa::PgCoaRepository::new(self.conn)
    }
}
