//! Sealed reports on the already-routed, eight-GUC TenantTx snapshot.
use crate::{PgStoreError, TenantTx};
pub use aifina_analytics::adapters::reports::registered;
use aifina_analytics::adapters::reports::{self, Report};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use sqlx::AssertSqlSafe;

fn backend(e: sqlx::Error) -> ProblemDetails {
    PgStoreError::Backend(e.to_string()).to_problem_details()
}
pub(crate) async fn query(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    p: &Report,
) -> Result<QueryPage, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let seq = p.horizon(
        sqlx::query_scalar(
            "SELECT coalesce(max(committed_seq),0) FROM fin_journal_sequence WHERE org_id=$1",
        )
        .bind(org)
        .fetch_one(tx.conn())
        .await
        .map_err(backend)?,
    )?;
    let requested = p.projection_accounts();
    if !requested.is_empty() {
        use aifina_analytics::adapters::reports::copilot;
        let sql = AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM ({}) AS eligible WHERE id = ANY($5::text[])",
            copilot::ACCOUNTS
        ));
        let found: i64 = sqlx::query_scalar(sql)
            .bind(org)
            .bind(p.book())
            .bind(p.currency())
            .bind(p.end())
            .bind(
                requested
                    .into_iter()
                    .map(|account| account.as_str())
                    .collect::<Vec<_>>(),
            )
            .fetch_one(tx.conn())
            .await
            .map_err(backend)?;
        copilot::check_accounts(p, found)?;
    }
    for book in p.books() {
        if (!ctx.read_sensitive || ctx.visible_direction_ids != "*")
            && sqlx::query_scalar::<_, bool>(
                "SELECT partial_scope FROM axioma.turnover_contour($1,$2,$3,$4,$5)",
            )
            .bind(book)
            .bind(p.currency())
            .bind(p.start())
            .bind(p.end())
            .bind(seq)
            .fetch_one(tx.conn())
            .await
            .map_err(backend)?
        {
            return Err(reports::partial_error());
        }
    }
    reports::JournalScan::POSTGRES.read(tx, ctx, p, seq).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn report_smoke_statements_bind_the_authorized_prefix() {
        for sql in [super::reports::LINES, super::reports::PAIRS] {
            for condition in [
                "e.org_id=$1",
                "e.book_code=$2",
                "e.functional_currency=$3",
                "e.occurred_on BETWEEN $4 AND $5",
                "e.sequence<=$6",
                "s.org_id=e.org_id",
            ] {
                assert!(sql.contains(condition));
            }
        }
    }
}
