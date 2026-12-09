//! Actor-visible facts on the caller's semantic read connection.
use super::db;
use aifina_core::{Money, ProblemDetails, TenantCtx};
use aifina_ledger::{
    adapters::journal_queries::JournalQuery,
    application::profit_reconciliation_bridge_metric::ProfitReconciliation,
};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

pub(crate) fn query(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    sel: JournalQuery,
) -> Result<Value, ProblemDetails> {
    match sel {
        JournalQuery::Period(book, date) => {
            if ctx.visible_direction_ids != "*" {
                return Ok(Value::Null);
            }
            let date = date.to_string();
            let state: Option<(String, i64)> = conn
                .query_row(
                    include_str!("../../../sql/periods/read_lock.sql"),
                    rusqlite::params![ctx.org_id.as_str(), book.as_str(), &date[..7]],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db)?;
            Ok(state.map_or(Value::Null, |(status,epoch)|json!({"lockStatus":status,"lockEpoch":epoch,"bookCode":book,"postingPeriod":&date[..7]})))
        }
        JournalQuery::TaxPeriod(regime, period) => {
            crate::adapters::periods::reads::read_tax_period(conn, ctx, &regime, &period)
        }
        JournalQuery::AmendedDeltas(doc_id) => {
            crate::adapters::periods::reads::read_amended_deltas(conn, ctx, &doc_id)
        }
        JournalQuery::VatRegister {
            document_id,
            vat_period,
        } => crate::adapters::periods::reads::read_vat_register(
            conn,
            ctx,
            document_id.as_ref(),
            vat_period.as_deref(),
        ),
        JournalQuery::LotLineage(lot_id) => {
            crate::adapters::periods::reads::read_lot_lineage_view(conn, ctx, &lot_id)
        }
        JournalQuery::Entry(id) => {
            let raw = conn
                .query_row(
                    include_str!("../../../sql/universal_journal/queries/original_group.sql"),
                    rusqlite::params![
                        ctx.org_id.as_str(),
                        id.as_str(),
                        ctx.read_sensitive,
                        &ctx.visible_direction_ids
                    ],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(db)?;
            Ok(raw
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .map_err(db)?
                .unwrap_or(Value::Null))
        }
        JournalQuery::Turnover(currency, grain) => {
            let rows = conn
                .prepare_cached(include_str!(
                    "../../../sql/universal_journal/queries/turnovers.sql"
                ))
                .map_err(db)?
                .query_map(
                    rusqlite::params![
                        ctx.org_id.as_str(),
                        currency.as_str(),
                        ctx.read_sensitive,
                        &ctx.visible_direction_ids,
                        grain
                    ],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    },
                )
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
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
            let rows = conn
                .prepare_cached(include_str!(
                    "../../../sql/universal_journal/queries/profit.sql"
                ))
                .map_err(db)?
                .query_map(
                    rusqlite::params![
                        ctx.org_id.as_str(),
                        currency.as_str(),
                        ctx.read_sensitive,
                        &ctx.visible_direction_ids
                    ],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            serde_json::to_value(ProfitReconciliation::from_book_totals(currency, rows)?)
                .map_err(db)
        }
    }
}
