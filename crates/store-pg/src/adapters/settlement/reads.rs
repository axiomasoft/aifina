//! PostgreSQL 19 semantic query handlers for settlement views.

use aifina_core::{
    CurrencyCode, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ledger::adapters::settlement_queries::{
    AccountCursor, AllocationsAccess, BalancesAccess, BatchesAccess, CreatedCursor, OpenItemCursor,
    OpenItemsAccess, PageSize, SettlementAccountTurnoverRow, SettlementAllocationViewRow,
    SettlementQuery, trim_page,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ports::QueryPage;
use sqlx::{PgConnection, Row};

use super::codec::{batch_from_row, open_item_from_row};
use super::repo_helpers::attach_legs;
use super::{db_err, pg_err};

macro_rules! queries_sql {
    ($($name:ident = $head:literal $(+ $tail:literal)+;)*) => {$(
        const $name: &str = concat!(
            include_str!(concat!("../../../sql/settlement/queries/", $head)),
            $(include_str!(concat!("../../../sql/settlement/queries/", $tail)),)+
        );
    )*};
}

// One static statement per index path (see `OpenItemsAccess` and friends): the driving filter is
// a plain equality, so the planner can use the matching index instead of a `$n IS NULL OR ...`
// generic plan. Every variant takes the same binds, in the same order.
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

pub(crate) async fn query(
    conn: &mut PgConnection,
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
            let rows = sqlx::query(sql)
                .bind(org)
                .bind(f.book_code.map(BookScope::as_str))
                .bind(f.party_id.as_ref().map(PartyId::as_str))
                .bind(f.contract_id.as_ref().map(PrefixedUlid::as_str))
                .bind(f.currency.map(|c| c.as_str().to_owned()))
                .bind(f.status.map(|s| s.as_str()))
                .bind(f.open_item_id.as_ref().map(PrefixedUlid::as_str))
                .bind(after_date)
                .bind(after_id)
                .bind(f.page_size.map(PageSize::fetch_limit))
                .fetch_all(&mut *conn)
                .await
                .map_err(pg_err)?;
            let mut items: Vec<_> = rows
                .iter()
                .map(open_item_from_row)
                .collect::<Result<_, _>>()?;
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
            let (after_ms, after_id) = f.cursor.as_ref().map_or_else(
                || (CreatedCursor::START.0, CreatedCursor::START.1.to_owned()),
                |c| (c.created_at_ms(), c.id().to_owned()),
            );
            let rows = sqlx::query(sql)
                .bind(org)
                .bind(f.batch_id.as_ref().map(PrefixedUlid::as_str))
                .bind(f.open_item_id.as_ref().map(PrefixedUlid::as_str))
                .bind(after_ms)
                .bind(after_id)
                .bind(f.page_size.map(PageSize::fetch_limit))
                .fetch_all(&mut *conn)
                .await
                .map_err(pg_err)?;
            let mut batches = rows
                .iter()
                .map(batch_from_row)
                .collect::<Result<Vec<_>, _>>()?;
            let next_cursor = trim_page(&mut batches, f.page_size, |(b, _)| {
                CreatedCursor::new(b.created_at_ms, b.id.clone())
            });
            let out = attach_legs(&mut *conn, org, batches).await?;
            page(&out, next_cursor)
        }
        SettlementQuery::Allocations(f) => {
            let sql = match f.access() {
                AllocationsAccess::ById => ALLOCATIONS_BY_ID,
                AllocationsAccess::Scan => ALLOCATIONS_SCAN,
            };
            let (after_ms, after_id) = f.cursor.as_ref().map_or_else(
                || (CreatedCursor::START.0, CreatedCursor::START.1.to_owned()),
                |c| (c.created_at_ms(), c.id().to_owned()),
            );
            let rows = sqlx::query(sql)
                .bind(org)
                .bind(f.batch_id.as_ref().map(PrefixedUlid::as_str))
                .bind(after_ms)
                .bind(after_id)
                .bind(f.page_size.map(PageSize::fetch_limit))
                .fetch_all(&mut *conn)
                .await
                .map_err(pg_err)?;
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
            let next_cursor = trim_page(&mut out, f.page_size, |a| {
                CreatedCursor::new(a.created_at_ms, a.id.clone())
            });
            page(&out, next_cursor)
        }
        SettlementQuery::Balances(f) => {
            let sql = match f.access() {
                BalancesAccess::ByParty => BALANCES_BY_PARTY,
                BalancesAccess::ByPeriod => BALANCES_BY_PERIOD,
                BalancesAccess::Scan => BALANCES_SCAN,
            };
            let rows = sqlx::query(sql)
                .bind(org)
                .bind(f.book_code.as_str())
                .bind(f.currency.as_str())
                .bind(f.period_id.as_deref())
                .bind(f.party_id.as_ref().map(PartyId::as_str))
                .bind(f.contract_id.as_ref().map(PrefixedUlid::as_str))
                .bind(
                    f.cursor
                        .as_ref()
                        .map_or(AccountCursor::START, AccountCursor::account_code),
                )
                .bind(f.page_size.map(PageSize::fetch_limit))
                .fetch_all(&mut *conn)
                .await
                .map_err(pg_err)?;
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
            let next_cursor = trim_page(&mut out, f.page_size, |r| {
                AccountCursor::new(&r.account_code)
            });
            page(&out, next_cursor)
        }
        SettlementQuery::FxRevaluations(f) => {
            page_of(super::fx::query_fx_revaluations(conn, ctx, f).await?, None)
        }
    }
}

fn page<T: serde::Serialize>(
    rows: &[T],
    next_cursor: Option<String>,
) -> Result<QueryPage, ProblemDetails> {
    page_of(serde_json::to_value(rows).map_err(db_err)?, next_cursor)
}

fn page_of(
    data: serde_json::Value,
    next_cursor: Option<String>,
) -> Result<QueryPage, ProblemDetails> {
    Ok(QueryPage { data, next_cursor })
}
