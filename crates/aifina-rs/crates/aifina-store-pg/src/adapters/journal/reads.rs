//! Actor-visible facts on the caller's semantic read connection.
use super::db;
use aifina_core::{Money, ProblemDetails, TenantCtx};
use aifina_ledger::{
    adapters::journal_queries::JournalQuery,
    application::profit_reconciliation_bridge_metric::ProfitReconciliation,
};
use serde_json::{Value, json};

pub(crate) async fn query(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    sel: JournalQuery,
) -> Result<Value, ProblemDetails> {
    match sel {
        JournalQuery::Period(book, date) => {
            if ctx.visible_direction_ids != "*" {
                return Ok(Value::Null);
            }
            let date = date.to_string();
            let state: Option<(String, i64)> =
                sqlx::query_as(include_str!("../../../sql/periods/read_lock.sql"))
                    .bind(ctx.org_id.as_str())
                    .bind(book.as_str())
                    .bind(&date[..7])
                    .fetch_optional(conn)
                    .await
                    .map_err(db)?;
            Ok(state.map_or(Value::Null, |(status,epoch)|json!({"lockStatus":status,"lockEpoch":epoch,"bookCode":book,"postingPeriod":&date[..7]})))
        }
        JournalQuery::TaxPeriod(regime, period) => {
            crate::adapters::periods::reads::read_tax_period(conn, ctx, &regime, &period).await
        }
        JournalQuery::AmendedDeltas(doc_id) => {
            crate::adapters::periods::reads::read_amended_deltas(conn, ctx, &doc_id).await
        }
        JournalQuery::VatRegister {
            document_id,
            vat_period,
        } => {
            crate::adapters::periods::reads::read_vat_register(
                conn,
                ctx,
                document_id.as_ref(),
                vat_period.as_deref(),
            )
            .await
        }
        JournalQuery::LotLineage(lot_id) => {
            crate::adapters::periods::reads::read_lot_lineage_view(conn, ctx, &lot_id).await
        }
        JournalQuery::Entry(id) => {
            let raw = sqlx::query_scalar::<_, String>(include_str!(
                "../../../sql/universal_journal/queries/original_group.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(id.as_str())
            .bind(ctx.read_sensitive)
            .bind(&ctx.visible_direction_ids)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
            Ok(raw
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .map_err(db)?
                .unwrap_or(Value::Null))
        }
        JournalQuery::Turnover(currency, grain) => {
            let rows = sqlx::query_as::<_, (String, String, String, String, String, String)>(
                include_str!("../../../sql/universal_journal/queries/turnovers.sql"),
            )
            .bind(ctx.org_id.as_str())
            .bind(currency.as_str())
            .bind(ctx.read_sensitive)
            .bind(&ctx.visible_direction_ids)
            .bind(grain)
            .fetch_all(&mut *conn)
            .await
            .map_err(db)?;
            let mut out = Vec::new();
            for (book, period, account, slice, dr, cr) in rows {
                let money = |s: &str| Money::new(s.parse().map_err(db)?, currency).map_err(db);
                let debit = money(&dr)?;
                let credit = money(&cr)?;
                out.push(json!({"bookCode":book,"period":period,"accountVersionId":account,"slice":slice,"turnoverDr":debit,"turnoverCr":credit,"balance":debit.checked_sub(credit).map_err(db)?}));
            }
            Ok(Value::Array(out))
        }
        JournalQuery::Profit(currency) => {
            let rows = sqlx::query_as::<_, (String, String, String)>(include_str!(
                "../../../sql/universal_journal/queries/profit.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(currency.as_str())
            .bind(ctx.read_sensitive)
            .bind(&ctx.visible_direction_ids)
            .fetch_all(&mut *conn)
            .await
            .map_err(db)?;
            serde_json::to_value(ProfitReconciliation::from_book_totals(currency, rows)?)
                .map_err(db)
        }
    }
}
