//! SQLite 3.54+ STRICT semantic query handlers for settlement views.

use aifina_core::{
    CurrencyCode, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ledger::adapters::settlement_queries::{
    SettlementAccountTurnoverRow, SettlementAllocationViewRow, SettlementQuery,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::SettlementBatchWithLegs;
use rusqlite::Connection;
use serde_json::Value;

use super::codec::{batch_from_row, leg_from_row, open_item_from_row};
use super::db_err;

pub(crate) fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    q: SettlementQuery,
) -> Result<Value, ProblemDetails> {
    let org = ctx.org_id.as_str();
    match q {
        SettlementQuery::OpenItems(f) => {
            let mut stmt = conn
                .prepare_cached(include_str!(
                    "../../../sql/settlement/queries/select_open_items_query.sql"
                ))
                .map_err(db_err)?;
            let ccy = f.currency.map(|c| c.as_str().to_owned());
            let rows = stmt
                .query_map(
                    rusqlite::params![
                        org,
                        f.book_code.map(BookScope::as_str),
                        f.party_id.as_ref().map(PartyId::as_str),
                        f.contract_id.as_ref().map(PrefixedUlid::as_str),
                        ccy,
                        f.status.map(|s| s.as_str()),
                        f.open_item_id.as_ref().map(PrefixedUlid::as_str),
                    ],
                    |r| Ok(open_item_from_row(r)),
                )
                .map_err(db_err)?;
            let mut items = Vec::new();
            for r in rows {
                items.push(r.map_err(db_err)??);
            }
            serde_json::to_value(&items).map_err(db_err)
        }
        SettlementQuery::Batches(f) => {
            let mut stmt = conn
                .prepare_cached(include_str!(
                    "../../../sql/settlement/queries/select_batches_query.sql"
                ))
                .map_err(db_err)?;
            let rows = stmt
                .query_map(
                    rusqlite::params![
                        org,
                        f.batch_id.as_ref().map(PrefixedUlid::as_str),
                        f.open_item_id.as_ref().map(PrefixedUlid::as_str),
                    ],
                    |r| Ok(batch_from_row(r)),
                )
                .map_err(db_err)?;
            let mut parsed = Vec::new();
            for r in rows {
                parsed.push(r.map_err(db_err)??);
            }
            let mut out = Vec::with_capacity(parsed.len());
            let mut leg_stmt = conn
                .prepare_cached(include_str!(
                    "../../../sql/settlement/queries/select_batch_legs.sql"
                ))
                .map_err(db_err)?;
            for (batch, is_unallocated) in parsed {
                let lrows = leg_stmt
                    .query_map(rusqlite::params![org, batch.id.as_str()], |r| {
                        Ok(leg_from_row(r))
                    })
                    .map_err(db_err)?;
                let mut legs = Vec::new();
                for lr in lrows {
                    legs.push(lr.map_err(db_err)??);
                }
                out.push(SettlementBatchWithLegs {
                    batch,
                    legs,
                    is_unallocated,
                });
            }
            serde_json::to_value(&out).map_err(db_err)
        }
        SettlementQuery::Allocations(f) => {
            let mut stmt = conn
                .prepare_cached(include_str!(
                    "../../../sql/settlement/queries/select_allocations_view.sql"
                ))
                .map_err(db_err)?;
            let rows = stmt
                .query_map(
                    rusqlite::params![org, f.batch_id.as_ref().map(PrefixedUlid::as_str)],
                    |row| {
                        let ccy_s: String = row.get(12)?;
                        let fccy_s: String = row.get(13)?;
                        let id_s: String = row.get(0)?;
                        let book_s: String = row.get(1)?;
                        let inv_s: String = row.get(2)?;
                        let adv_s: String = row.get(3)?;
                        let mode_s: String = row.get(4)?;
                        let amt: i64 = row.get(5)?;
                        let bu: i64 = row.get(6)?;
                        let vat: i64 = row.get(7)?;
                        let clr_s: String = row.get(8)?;
                        let vat_e: Option<String> = row.get(9)?;
                        let fx_e: Option<String> = row.get(10)?;
                        let created: i64 = row.get(11)?;
                        Ok((
                            ccy_s, fccy_s, id_s, book_s, inv_s, adv_s, mode_s, amt, bu, vat, clr_s,
                            vat_e, fx_e, created,
                        ))
                    },
                )
                .map_err(db_err)?;
            let mut out = Vec::new();
            for r in rows {
                let (
                    ccy_s,
                    fccy_s,
                    id_s,
                    book_s,
                    inv_s,
                    adv_s,
                    mode_s,
                    amt,
                    bu,
                    vat,
                    clr_s,
                    vat_e,
                    fx_e,
                    created,
                ) = r.map_err(db_err)?;
                let ccy = CurrencyCode::parse(&ccy_s).map_err(db_err)?;
                let func_ccy = CurrencyCode::parse(&fccy_s).map_err(db_err)?;
                out.push(SettlementAllocationViewRow {
                    id: PrefixedUlid::parse(&id_s).map_err(db_err)?,
                    book_code: BookScope::parse(&book_s)?,
                    invoice_item_id: PrefixedUlid::parse(&inv_s).map_err(db_err)?,
                    advance_item_id: PrefixedUlid::parse(&adv_s).map_err(db_err)?,
                    allocation_mode: mode_s,
                    allocated_amount: Money::new(amt, ccy).map_err(db_err)?,
                    allocated_bu_base: Money::new(bu, func_ccy).map_err(db_err)?,
                    allocated_vat: Money::new(vat, ccy).map_err(db_err)?,
                    clearing_entry_id: JournalEntryId::parse(&clr_s).map_err(db_err)?,
                    vat_deduction_entry_id: vat_e
                        .map(|s| JournalEntryId::parse(&s).map_err(db_err))
                        .transpose()?,
                    fx_realized_entry_id: fx_e
                        .map(|s| JournalEntryId::parse(&s).map_err(db_err))
                        .transpose()?,
                    created_at_ms: created,
                });
            }
            serde_json::to_value(&out).map_err(db_err)
        }
        SettlementQuery::Balances(f) => {
            let mut stmt = conn
                .prepare_cached(include_str!(
                    "../../../sql/settlement/queries/select_settlement_balances.sql"
                ))
                .map_err(db_err)?;
            let rows = stmt
                .query_map(
                    rusqlite::params![
                        org,
                        f.book_code.as_str(),
                        f.currency.as_str(),
                        f.period_id.as_deref(),
                        f.party_id.as_ref().map(PartyId::as_str),
                        f.contract_id.as_ref().map(PrefixedUlid::as_str),
                    ],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, i64>(3)?,
                        ))
                    },
                )
                .map_err(db_err)?;
            let mut out = Vec::new();
            for r in rows {
                let (code, book_s, dr, cr) = r.map_err(db_err)?;
                let net = dr
                    .checked_sub(cr)
                    .ok_or_else(|| db_err("balance overflow"))?;
                out.push(SettlementAccountTurnoverRow {
                    account_code: code,
                    book_code: BookScope::parse(&book_s)?,
                    turnover_dr: Money::new(dr, f.currency).map_err(db_err)?,
                    turnover_cr: Money::new(cr, f.currency).map_err(db_err)?,
                    net_balance: Money::new(net, f.currency).map_err(db_err)?,
                });
            }
            serde_json::to_value(&out).map_err(db_err)
        }
        SettlementQuery::FxRevaluations(f) => super::fx::query_fx_revaluations(conn, ctx, f),
    }
}
