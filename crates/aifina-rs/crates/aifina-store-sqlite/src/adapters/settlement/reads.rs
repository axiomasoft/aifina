//! SQLite 3.54+ STRICT semantic query handlers for settlement views.

use aifina_core::{
    CurrencyCode, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ledger::adapters::settlement_queries::{
    AccountCursor, AllocationsAccess, BalancesAccess, BatchesAccess, CreatedCursor, OpenItemCursor,
    OpenItemsAccess, PageSize, SettlementAccountTurnoverRow, SettlementAllocationViewRow,
    SettlementQuery, trim_page,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::SettlementBatchWithLegs;
use aifina_ports::QueryPage;
use rusqlite::Connection;

use super::codec::{batch_from_row, leg_from_row, open_item_from_row};
use super::db_err;

macro_rules! queries_sql {
    ($($name:ident = $head:literal $(+ $tail:literal)+;)*) => {$(
        const $name: &str = concat!(
            include_str!(concat!("../../../sql/settlement/queries/", $head)),
            $(include_str!(concat!("../../../sql/settlement/queries/", $tail)),)+
        );
    )*};
}

// One static statement per index path (see `OpenItemsAccess` and friends): the driving filter is
// a plain equality, so SQLite picks the matching index instead of scanning behind
// `?n IS NULL OR ...`. Every variant takes the same binds, in the same order.
queries_sql! {
    OPEN_ITEMS_BY_ID = "open_items_head.sql" + "open_items_by_id.sql";
    OPEN_ITEMS_BY_PARTY = "open_items_head.sql" + "open_items_by_party.sql";
    OPEN_ITEMS_SCAN = "open_items_head.sql" + "open_items_scan.sql";
    BATCHES_BY_ID = "batches_head.sql" + "batches_by_id.sql";
    BATCHES_BY_OPEN_ITEM = "batches_head.sql" + "batches_by_open_item.sql";
    BATCHES_SCAN = "batches_head.sql" + "batches_scan.sql";
    ALLOCATIONS_BY_ID = "allocations_head.sql" + "allocations_by_id.sql";
    ALLOCATIONS_SCAN = "allocations_head.sql" + "allocations_scan.sql";
    BALANCES_BY_PARTY = "balances_head.sql" + "balances_by_party.sql" + "balances_foot.sql";
    BALANCES_BY_PERIOD = "balances_head.sql" + "balances_by_period.sql" + "balances_foot.sql";
    BALANCES_SCAN = "balances_head.sql" + "balances_scan.sql" + "balances_foot.sql";
}

/// SQLite `LIMIT`: a negative bound means no limit.
fn limit(size: Option<PageSize>) -> i64 {
    size.map_or(-1, PageSize::fetch_limit)
}

fn created_key(cursor: Option<&CreatedCursor>) -> (i64, String) {
    cursor.map_or_else(
        || (CreatedCursor::START.0, CreatedCursor::START.1.to_owned()),
        |c| (c.created_at_ms(), c.id().to_owned()),
    )
}

pub(crate) fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    q: SettlementQuery,
) -> Result<QueryPage, ProblemDetails> {
    let org = ctx.org_id.as_str();
    match q {
        SettlementQuery::OpenItems(f) => {
            let sql = match f.access() {
                OpenItemsAccess::ById => OPEN_ITEMS_BY_ID,
                OpenItemsAccess::ByParty => OPEN_ITEMS_BY_PARTY,
                OpenItemsAccess::Scan => OPEN_ITEMS_SCAN,
            };
            let (after_date, after_id) = f.cursor.as_ref().map_or_else(
                || {
                    (
                        OpenItemCursor::START.0.to_owned(),
                        OpenItemCursor::START.1.to_owned(),
                    )
                },
                |c| (c.economic_date(), c.id().to_owned()),
            );
            let mut stmt = conn.prepare_cached(sql).map_err(db_err)?;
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
                        after_date,
                        after_id,
                        limit(f.page_size),
                    ],
                    |r| Ok(open_item_from_row(r)),
                )
                .map_err(db_err)?;
            let mut items = Vec::new();
            for r in rows {
                items.push(r.map_err(db_err)??);
            }
            let next_cursor = trim_page(&mut items, f.page_size, |i| {
                OpenItemCursor::new(i.economic_date, i.id.clone())
            });
            page(&items, next_cursor)
        }
        SettlementQuery::Batches(f) => {
            let sql = match f.access() {
                BatchesAccess::ById => BATCHES_BY_ID,
                BatchesAccess::ByOpenItem => BATCHES_BY_OPEN_ITEM,
                BatchesAccess::Scan => BATCHES_SCAN,
            };
            let (after_ms, after_id) = created_key(f.cursor.as_ref());
            let mut stmt = conn.prepare_cached(sql).map_err(db_err)?;
            let rows = stmt
                .query_map(
                    rusqlite::params![
                        org,
                        f.batch_id.as_ref().map(PrefixedUlid::as_str),
                        f.open_item_id.as_ref().map(PrefixedUlid::as_str),
                        after_ms,
                        after_id,
                        limit(f.page_size),
                    ],
                    |r| Ok(batch_from_row(r)),
                )
                .map_err(db_err)?;
            let mut parsed = Vec::new();
            for r in rows {
                parsed.push(r.map_err(db_err)??);
            }
            let next_cursor = trim_page(&mut parsed, f.page_size, |(b, _)| {
                CreatedCursor::new(b.created_at_ms, b.id.clone())
            });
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
            page(&out, next_cursor)
        }
        SettlementQuery::Allocations(f) => {
            let sql = match f.access() {
                AllocationsAccess::ById => ALLOCATIONS_BY_ID,
                AllocationsAccess::Scan => ALLOCATIONS_SCAN,
            };
            let (after_ms, after_id) = created_key(f.cursor.as_ref());
            let mut stmt = conn.prepare_cached(sql).map_err(db_err)?;
            let rows = stmt
                .query_map(
                    rusqlite::params![
                        org,
                        f.batch_id.as_ref().map(PrefixedUlid::as_str),
                        after_ms,
                        after_id,
                        limit(f.page_size),
                    ],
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
            let next_cursor = trim_page(&mut out, f.page_size, |a| {
                CreatedCursor::new(a.created_at_ms, a.id.clone())
            });
            page(&out, next_cursor)
        }
        SettlementQuery::Balances(f) => {
            let mut stmt = conn
                .prepare_cached(match f.access() {
                    BalancesAccess::ByParty => BALANCES_BY_PARTY,
                    BalancesAccess::ByPeriod => BALANCES_BY_PERIOD,
                    BalancesAccess::Scan => BALANCES_SCAN,
                })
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
                        f.cursor
                            .as_ref()
                            .map_or(AccountCursor::START, AccountCursor::account_code),
                        limit(f.page_size),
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
            let next_cursor = trim_page(&mut out, f.page_size, |r| {
                AccountCursor::new(&r.account_code)
            });
            page(&out, next_cursor)
        }
        SettlementQuery::FxRevaluations(f) => Ok(QueryPage {
            data: super::fx::query_fx_revaluations(conn, ctx, f)?,
            next_cursor: None,
        }),
    }
}

fn page<T: serde::Serialize>(
    rows: &[T],
    next_cursor: Option<String>,
) -> Result<QueryPage, ProblemDetails> {
    Ok(QueryPage {
        data: serde_json::to_value(rows).map_err(db_err)?,
        next_cursor,
    })
}
