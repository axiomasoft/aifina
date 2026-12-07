//! PostgreSQL 19 semantic query handlers for settlement views.

use aifina_core::{
    CurrencyCode, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ledger::adapters::settlement_queries::{
    SettlementAccountTurnoverRow, SettlementAllocationViewRow, SettlementQuery,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::SettlementBatchWithLegs;
use serde_json::Value;
use sqlx::{PgConnection, Row};

use super::codec::{batch_from_row, leg_from_row, open_item_from_row};
use super::db_err;

pub(crate) async fn query(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    q: SettlementQuery,
) -> Result<Value, ProblemDetails> {
    let org = ctx.org_id.as_str();
    match q {
        SettlementQuery::OpenItems(f) => {
            let rows = sqlx::query(include_str!(
                "../../../sql/settlement/queries/select_open_items_query.sql"
            ))
            .bind(org)
            .bind(f.book_code.map(BookScope::as_str))
            .bind(f.party_id.as_ref().map(PartyId::as_str))
            .bind(f.contract_id.as_ref().map(PrefixedUlid::as_str))
            .bind(f.currency.map(|c| c.as_str().to_owned()))
            .bind(f.status.map(|s| s.as_str()))
            .bind(f.open_item_id.as_ref().map(PrefixedUlid::as_str))
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
            let items: Vec<_> = rows
                .iter()
                .map(open_item_from_row)
                .collect::<Result<_, _>>()?;
            serde_json::to_value(&items).map_err(db_err)
        }
        SettlementQuery::Batches(f) => {
            let rows = sqlx::query(include_str!(
                "../../../sql/settlement/queries/select_batches_query.sql"
            ))
            .bind(org)
            .bind(f.batch_id.as_ref().map(PrefixedUlid::as_str))
            .bind(f.open_item_id.as_ref().map(PrefixedUlid::as_str))
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
            let mut out = Vec::with_capacity(rows.len());
            for row in &rows {
                let (batch, is_unallocated) = batch_from_row(row)?;
                let leg_rows = sqlx::query(include_str!(
                    "../../../sql/settlement/queries/select_batch_legs.sql"
                ))
                .bind(org)
                .bind(batch.id.as_str())
                .fetch_all(&mut *conn)
                .await
                .map_err(db_err)?;
                let legs = leg_rows
                    .iter()
                    .map(leg_from_row)
                    .collect::<Result<_, _>>()?;
                out.push(SettlementBatchWithLegs {
                    batch,
                    legs,
                    is_unallocated,
                });
            }
            serde_json::to_value(&out).map_err(db_err)
        }
        SettlementQuery::Allocations(f) => {
            let rows = sqlx::query(include_str!(
                "../../../sql/settlement/queries/select_allocations_view.sql"
            ))
            .bind(org)
            .bind(f.batch_id.as_ref().map(PrefixedUlid::as_str))
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
            let mut out = Vec::with_capacity(rows.len());
            for row in &rows {
                let ccy =
                    CurrencyCode::parse(&row.try_get::<String, _>("currency").map_err(db_err)?)
                        .map_err(db_err)?;
                let func_ccy = CurrencyCode::parse(
                    &row.try_get::<String, _>("functional_currency")
                        .map_err(db_err)?,
                )
                .map_err(db_err)?;
                let opt_entry = |c: &str| -> Result<Option<JournalEntryId>, ProblemDetails> {
                    let v: Option<String> = row.try_get(c).map_err(db_err)?;
                    v.map(|s| JournalEntryId::parse(&s).map_err(db_err))
                        .transpose()
                };
                out.push(SettlementAllocationViewRow {
                    id: PrefixedUlid::parse(&row.try_get::<String, _>("id").map_err(db_err)?)
                        .map_err(db_err)?,
                    book_code: BookScope::parse(
                        &row.try_get::<String, _>("book_code").map_err(db_err)?,
                    )?,
                    invoice_item_id: PrefixedUlid::parse(
                        &row.try_get::<String, _>("invoice_item_id")
                            .map_err(db_err)?,
                    )
                    .map_err(db_err)?,
                    advance_item_id: PrefixedUlid::parse(
                        &row.try_get::<String, _>("advance_item_id")
                            .map_err(db_err)?,
                    )
                    .map_err(db_err)?,
                    allocation_mode: row.try_get("allocation_mode").map_err(db_err)?,
                    allocated_amount: Money::new(
                        row.try_get("allocated_amount_minor").map_err(db_err)?,
                        ccy,
                    )
                    .map_err(db_err)?,
                    allocated_bu_base: Money::new(
                        row.try_get("allocated_bu_base_minor").map_err(db_err)?,
                        func_ccy,
                    )
                    .map_err(db_err)?,
                    allocated_vat: Money::new(
                        row.try_get("allocated_vat_minor").map_err(db_err)?,
                        ccy,
                    )
                    .map_err(db_err)?,
                    clearing_entry_id: JournalEntryId::parse(
                        &row.try_get::<String, _>("clearing_entry_id")
                            .map_err(db_err)?,
                    )
                    .map_err(db_err)?,
                    vat_deduction_entry_id: opt_entry("vat_deduction_entry_id")?,
                    fx_realized_entry_id: opt_entry("fx_realized_entry_id")?,
                    created_at_ms: row.try_get("created_at").map_err(db_err)?,
                });
            }
            serde_json::to_value(&out).map_err(db_err)
        }
        SettlementQuery::Balances(f) => {
            let rows = sqlx::query(include_str!(
                "../../../sql/settlement/queries/select_settlement_balances.sql"
            ))
            .bind(org)
            .bind(f.book_code.as_str())
            .bind(f.currency.as_str())
            .bind(f.period_id.as_deref())
            .bind(f.party_id.as_ref().map(PartyId::as_str))
            .bind(f.contract_id.as_ref().map(PrefixedUlid::as_str))
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
            let mut out = Vec::with_capacity(rows.len());
            for row in &rows {
                let dr: i64 = row.try_get("turnover_dr").map_err(db_err)?;
                let cr: i64 = row.try_get("turnover_cr").map_err(db_err)?;
                let net = dr
                    .checked_sub(cr)
                    .ok_or_else(|| db_err("balance overflow"))?;
                out.push(SettlementAccountTurnoverRow {
                    account_code: row.try_get("account_code").map_err(db_err)?,
                    book_code: BookScope::parse(
                        &row.try_get::<String, _>("book_code").map_err(db_err)?,
                    )?,
                    turnover_dr: Money::new(dr, f.currency).map_err(db_err)?,
                    turnover_cr: Money::new(cr, f.currency).map_err(db_err)?,
                    net_balance: Money::new(net, f.currency).map_err(db_err)?,
                });
            }
            serde_json::to_value(&out).map_err(db_err)
        }
        SettlementQuery::FxRevaluations(f) => super::fx::query_fx_revaluations(conn, ctx, f).await,
    }
}
