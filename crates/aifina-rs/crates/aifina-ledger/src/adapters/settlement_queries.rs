//! Typed semantic query selectors and canonical DTOs for settlement reads (0 `serde_json::Value`).

use std::num::NonZeroU32;

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails,
    scan_json_strict,
};
use serde::{Deserialize, Serialize};

use crate::domain::coa::BookScope;
use crate::domain::settlement::{OpenItemStatus, invalid_settlement};

/// Filter for `fin.open_items`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenItemsFilter {
    /// Optional book scope filter (defaults to RSBU when omitted).
    #[serde(default)]
    pub book_code: Option<BookScope>,
    /// Optional party filter.
    #[serde(default)]
    pub party_id: Option<PartyId>,
    /// Optional contract filter.
    #[serde(default)]
    pub contract_id: Option<PrefixedUlid>,
    /// Optional currency filter.
    #[serde(default)]
    pub currency: Option<CurrencyCode>,
    /// Optional status filter.
    #[serde(default)]
    pub status: Option<OpenItemStatus>,
    /// Optional single open item ID filter.
    #[serde(default)]
    pub open_item_id: Option<PrefixedUlid>,
    /// Page size; absent returns the whole list (keyset paging is opt-in).
    #[serde(default)]
    pub page_size: Option<PageSize>,
    /// `nextCursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<OpenItemCursor>,
}

/// Filter for `fin.settlement_batches`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementBatchesFilter {
    /// Optional single batch ID.
    #[serde(default)]
    pub batch_id: Option<PrefixedUlid>,
    /// Optional open item ID filter.
    #[serde(default)]
    pub open_item_id: Option<PrefixedUlid>,
    /// Page size; absent returns the whole list (keyset paging is opt-in).
    #[serde(default)]
    pub page_size: Option<PageSize>,
    /// `nextCursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<CreatedCursor>,
}

/// Filter for `fin.settlement_allocations` (compatibility read view over 2-leg batches).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementAllocationsFilter {
    /// Optional batch ID filter.
    #[serde(default)]
    pub batch_id: Option<PrefixedUlid>,
    /// Page size; absent returns the whole list (keyset paging is opt-in).
    #[serde(default)]
    pub page_size: Option<PageSize>,
    /// `nextCursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<CreatedCursor>,
}

/// Filter for `fin.settlement_balances` (per-account signed turnovers & closing balance in Money).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementBalancesFilter {
    /// Target book scope.
    pub book_code: BookScope,
    /// Required currency filter (zero cross-currency mixing).
    pub currency: CurrencyCode,
    /// Optional posting period prefix (`YYYY-MM`).
    #[serde(default)]
    pub period_id: Option<String>,
    /// Optional party filter.
    #[serde(default)]
    pub party_id: Option<PartyId>,
    /// Optional contract filter.
    #[serde(default)]
    pub contract_id: Option<PrefixedUlid>,
    /// Page size; absent returns every account (keyset paging is opt-in).
    #[serde(default)]
    pub page_size: Option<PageSize>,
    /// `nextCursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<AccountCursor>,
}

/// One row from `fin.settlement_allocations` compatibility view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementAllocationViewRow {
    /// Batch ID.
    pub id: PrefixedUlid,
    /// Book scope.
    pub book_code: BookScope,
    /// Debit obligation open item ID.
    pub invoice_item_id: PrefixedUlid,
    /// Credit settlement open item ID.
    pub advance_item_id: PrefixedUlid,
    /// Allocation mode string.
    pub allocation_mode: String,
    /// Allocated principal amount with currency.
    pub allocated_amount: Money,
    /// Allocated BU base amount with currency.
    pub allocated_bu_base: Money,
    /// Allocated VAT amount with currency.
    pub allocated_vat: Money,
    /// Clearing journal entry ID.
    pub clearing_entry_id: JournalEntryId,
    /// Optional VAT deduction entry ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_deduction_entry_id: Option<JournalEntryId>,
    /// Optional FX realized entry ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_realized_entry_id: Option<JournalEntryId>,
    /// Creation timestamp in Unix ms.
    pub created_at_ms: i64,
}

/// One account row returned by `fin.settlement_balances` (all monetary fields as canonical `Money`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementAccountTurnoverRow {
    /// Account code from pinned CoA.
    pub account_code: String,
    /// Book scope.
    pub book_code: BookScope,
    /// Total debit turnover (signed red storno applied).
    pub turnover_dr: Money,
    /// Total credit turnover (signed red storno applied).
    pub turnover_cr: Money,
    /// Net debit minus credit balance.
    pub net_balance: Money,
}

pub use super::fx::FxRevaluationQueryFilter;

/// Largest page a caller may request from a settlement list.
pub const MAX_PAGE_SIZE: u32 = 1_000;

/// Validated page size (`1..=MAX_PAGE_SIZE`) of a keyset-paginated settlement list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct PageSize(NonZeroU32);

impl PageSize {
    /// Rows to fetch: one more than the page, so the caller can tell whether another page exists.
    #[must_use]
    pub fn fetch_limit(self) -> i64 {
        i64::from(self.0.get()) + 1
    }
}

impl TryFrom<u32> for PageSize {
    type Error = String;
    fn try_from(n: u32) -> Result<Self, String> {
        NonZeroU32::new(n)
            .filter(|n| n.get() <= MAX_PAGE_SIZE)
            .map(Self)
            .ok_or_else(|| format!("pageSize must be 1..={MAX_PAGE_SIZE}"))
    }
}

impl From<PageSize> for u32 {
    fn from(p: PageSize) -> Self {
        p.0.get()
    }
}

/// Drops the look-ahead row of a `fetch_limit` read and returns the cursor of the last kept row,
/// or `None` on the final page (and always when no page size was requested).
pub fn trim_page<T, C: Into<String>>(
    rows: &mut Vec<T>,
    size: Option<PageSize>,
    cursor_of: impl FnOnce(&T) -> C,
) -> Option<String> {
    page_boundary(rows, size).map(|last| cursor_of(last).into())
}

/// Trims a keyset read and returns the last retained row only when another page exists.
pub fn page_boundary<T>(rows: &mut Vec<T>, size: Option<PageSize>) -> Option<&T> {
    let size = usize::try_from(u32::from(size?)).ok()?;
    if rows.len() <= size {
        return None;
    }
    rows.truncate(size);
    rows.last()
}

fn split_cursor(raw: &str) -> Result<(&str, &str), String> {
    raw.split_once('|')
        .ok_or_else(|| "malformed cursor".to_owned())
}

/// Keyset position in `fin.open_items` (`economic_date`, `id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct OpenItemCursor {
    economic_date: BusinessDate,
    id: PrefixedUlid,
}

impl OpenItemCursor {
    /// Position of an already returned row.
    #[must_use]
    pub const fn new(economic_date: BusinessDate, id: PrefixedUlid) -> Self {
        Self { economic_date, id }
    }
    /// Date half of the key, `YYYY-MM-DD`.
    #[must_use]
    pub fn economic_date(&self) -> String {
        self.economic_date.to_string()
    }
    /// Identifier half of the key.
    #[must_use]
    pub fn id(&self) -> &str {
        self.id.as_str()
    }
    /// Key that sorts before every row: the first page starts here.
    pub const START: (&'static str, &'static str) = ("", "");
}

impl From<OpenItemCursor> for String {
    fn from(c: OpenItemCursor) -> Self {
        format!("{}|{}", c.economic_date, c.id)
    }
}

impl TryFrom<String> for OpenItemCursor {
    type Error = String;
    fn try_from(raw: String) -> Result<Self, String> {
        let (date, id) = split_cursor(&raw)?;
        Ok(Self {
            economic_date: BusinessDate::parse(date).map_err(|e| e.to_string())?,
            id: PrefixedUlid::parse(id).map_err(|e| e.to_string())?,
        })
    }
}

/// Keyset position in the batch-ordered lists (`created_at`, `id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CreatedCursor {
    created_at_ms: i64,
    id: PrefixedUlid,
}

impl CreatedCursor {
    /// Position of an already returned row.
    #[must_use]
    pub const fn new(created_at_ms: i64, id: PrefixedUlid) -> Self {
        Self { created_at_ms, id }
    }
    /// Creation time half of the key, Unix ms.
    #[must_use]
    pub const fn created_at_ms(&self) -> i64 {
        self.created_at_ms
    }
    /// Identifier half of the key.
    #[must_use]
    pub fn id(&self) -> &str {
        self.id.as_str()
    }
    /// Key that sorts before every row: the first page starts here.
    pub const START: (i64, &'static str) = (i64::MIN, "");
}

impl From<CreatedCursor> for String {
    fn from(c: CreatedCursor) -> Self {
        format!("{}|{}", c.created_at_ms, c.id)
    }
}

impl TryFrom<String> for CreatedCursor {
    type Error = String;
    fn try_from(raw: String) -> Result<Self, String> {
        let (ms, id) = split_cursor(&raw)?;
        Ok(Self {
            created_at_ms: ms.parse().map_err(|_| "malformed cursor".to_owned())?,
            id: PrefixedUlid::parse(id).map_err(|e| e.to_string())?,
        })
    }
}

/// Keyset position in `fin.settlement_balances` (account code).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AccountCursor(String);

impl AccountCursor {
    /// Position of an already returned row.
    #[must_use]
    pub fn new(account_code: &str) -> Self {
        Self(account_code.to_owned())
    }
    /// Account code of the last returned row.
    #[must_use]
    pub fn account_code(&self) -> &str {
        &self.0
    }
    /// Key that sorts before every account code: the first page starts here.
    pub const START: &'static str = "";
}

impl From<AccountCursor> for String {
    fn from(c: AccountCursor) -> Self {
        c.0
    }
}

impl TryFrom<String> for AccountCursor {
    type Error = String;
    fn try_from(raw: String) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > 64 {
            return Err("malformed cursor".to_owned());
        }
        Ok(Self(raw))
    }
}

/// Index path of a `fin.open_items` read. The most selective supplied filter drives an indexed
/// equality; the remaining filters stay as cheap residual checks on the narrowed rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenItemsAccess {
    /// Single row by primary key.
    ById,
    /// Rows of one counterparty (`fin_open_item_party_date_idx`).
    ByParty,
    /// Whole organization in date order (`fin_open_item_org_date_idx`).
    Scan,
}

impl OpenItemsFilter {
    /// Chooses the query variant for the supplied filters.
    #[must_use]
    pub const fn access(&self) -> OpenItemsAccess {
        if self.open_item_id.is_some() {
            OpenItemsAccess::ById
        } else if self.party_id.is_some() {
            OpenItemsAccess::ByParty
        } else {
            OpenItemsAccess::Scan
        }
    }
}

/// Index path of a `fin.settlement_batches` read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchesAccess {
    /// Single batch by primary key.
    ById,
    /// Batches that touch one open item (`fin_settlement_leg_item_idx`).
    ByOpenItem,
    /// Whole organization in creation order (`fin_settlement_batch_org_created_idx`).
    Scan,
}

impl SettlementBatchesFilter {
    /// Chooses the query variant for the supplied filters.
    #[must_use]
    pub const fn access(&self) -> BatchesAccess {
        if self.batch_id.is_some() {
            BatchesAccess::ById
        } else if self.open_item_id.is_some() {
            BatchesAccess::ByOpenItem
        } else {
            BatchesAccess::Scan
        }
    }
}

/// Index path of a `fin.settlement_allocations` read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllocationsAccess {
    /// Single allocation by batch primary key.
    ById,
    /// Whole organization in creation order.
    Scan,
}

impl SettlementAllocationsFilter {
    /// Chooses the query variant for the supplied filters.
    #[must_use]
    pub const fn access(&self) -> AllocationsAccess {
        if self.batch_id.is_some() {
            AllocationsAccess::ById
        } else {
            AllocationsAccess::Scan
        }
    }
}

/// Index path of a `fin.settlement_balances` read.
///
/// A counterparty or period equality drives the join; the remaining filters stay residual checks.
/// A contract without its party has no index of its own (the party always comes with the contract
/// in practice), so it falls back to the period or the whole book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BalancesAccess {
    /// Lines of one counterparty (`fin_journal_line_party_contract_idx`).
    ByParty,
    /// Entries of one posting period (`fin_journal_entry_org_period_idx`).
    ByPeriod,
    /// Every sealed line of the book.
    Scan,
}

impl SettlementBalancesFilter {
    /// Chooses the query variant for the supplied filters.
    #[must_use]
    pub const fn access(&self) -> BalancesAccess {
        if self.party_id.is_some() {
            BalancesAccess::ByParty
        } else if self.period_id.is_some() {
            BalancesAccess::ByPeriod
        } else {
            BalancesAccess::Scan
        }
    }
}

/// Supported settlement and FX semantic queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettlementQuery {
    /// List/filter open items.
    OpenItems(OpenItemsFilter),
    /// List/filter settlement batches and legs.
    Batches(SettlementBatchesFilter),
    /// Read 2-leg compatibility view `fin_settlement_allocation`.
    Allocations(SettlementAllocationsFilter),
    /// Read per-account turnovers and closing balances in one currency.
    Balances(SettlementBalancesFilter),
    /// Read immutable FX revaluation audit rows (`fin_fx_revaluation`).
    FxRevaluations(FxRevaluationQueryFilter),
}

/// Parses a registered settlement or FX semantic query selector.
pub fn parse_query(
    key: &str,
    filters_json: &str,
) -> Result<Option<SettlementQuery>, ProblemDetails> {
    if super::settlement::query_ability(key).is_none() {
        return Ok(None);
    }
    scan_json_strict(filters_json.as_bytes()).map_err(|e| {
        invalid_settlement("aifina.validation.invalid_payload", format!("{key}: {e}"))
    })?;
    let q = match key {
        "fin.open_items" => {
            SettlementQuery::OpenItems(serde_json::from_str(filters_json).map_err(|e| {
                invalid_settlement("aifina.validation.invalid_payload", e.to_string())
            })?)
        }
        "fin.settlement_batches" => {
            SettlementQuery::Batches(serde_json::from_str(filters_json).map_err(|e| {
                invalid_settlement("aifina.validation.invalid_payload", e.to_string())
            })?)
        }
        "fin.settlement_allocations" => {
            SettlementQuery::Allocations(serde_json::from_str(filters_json).map_err(|e| {
                invalid_settlement("aifina.validation.invalid_payload", e.to_string())
            })?)
        }
        "fin.settlement_balances" => {
            SettlementQuery::Balances(serde_json::from_str(filters_json).map_err(|e| {
                invalid_settlement("aifina.validation.invalid_payload", e.to_string())
            })?)
        }
        "fin.fx_revaluations" => {
            SettlementQuery::FxRevaluations(serde_json::from_str(filters_json).map_err(|e| {
                invalid_settlement("aifina.validation.invalid_payload", e.to_string())
            })?)
        }
        _ => return Ok(None),
    };
    Ok(Some(q))
}

#[cfg(test)]
mod paging_tests {
    use super::*;

    #[test]
    fn page_size_is_bounded() {
        assert!(PageSize::try_from(0).is_err());
        assert!(PageSize::try_from(MAX_PAGE_SIZE + 1).is_err());
        assert_eq!(PageSize::try_from(50).map(PageSize::fetch_limit), Ok(51));
    }

    #[test]
    fn cursors_round_trip_and_reject_garbage() {
        let id = "oit_01J0000000000000000000000A";
        let raw = format!("2026-03-04|{id}");
        let c = OpenItemCursor::try_from(raw.clone()).map_err(|e| e.to_string());
        assert_eq!(c.clone().map(String::from), Ok(raw));
        assert_eq!(c.map(|c| c.economic_date()), Ok("2026-03-04".to_owned()));
        assert!(OpenItemCursor::try_from("2026-13-40|x".to_owned()).is_err());
        assert!(CreatedCursor::try_from(format!("17|{id}")).is_ok());
        assert!(CreatedCursor::try_from(format!("x|{id}")).is_err());
        assert!(AccountCursor::try_from(String::new()).is_err());
    }

    #[test]
    fn trim_page_keeps_size_and_returns_last_kept_cursor() {
        let size = PageSize::try_from(2).ok();
        let mut rows = vec![1, 2, 3];
        assert_eq!(
            trim_page(&mut rows, size, |r| r.to_string()),
            Some("2".to_owned())
        );
        assert_eq!(rows, [1, 2]);
        let mut last = vec![1, 2];
        assert_eq!(trim_page(&mut last, size, |r| r.to_string()), None);
        let mut unpaged = vec![1, 2, 3];
        assert_eq!(trim_page(&mut unpaged, None, |r| r.to_string()), None);
        assert_eq!(unpaged.len(), 3);
    }

    #[test]
    fn the_most_selective_filter_drives_the_query() -> Result<(), ProblemDetails> {
        let parse = |json: &str| parse_query("fin.open_items", json);
        let Some(SettlementQuery::OpenItems(by_id)) = parse(
            r#"{"openItemId":"oit_01J0000000000000000000000A","partyId":"pty_01J0000000000000000000000A"}"#,
        )?
        else {
            panic!("open items filter");
        };
        assert_eq!(by_id.access(), OpenItemsAccess::ById);
        let Some(SettlementQuery::OpenItems(paged)) =
            parse(r#"{"pageSize":2,"cursor":"2026-03-04|oit_01J0000000000000000000000A"}"#)?
        else {
            panic!("open items filter");
        };
        assert_eq!(paged.access(), OpenItemsAccess::Scan);
        let Some(SettlementQuery::Balances(by_party)) = parse_query(
            "fin.settlement_balances",
            r#"{"bookCode":"RSBU","currency":"RUB","periodId":"2026-03","partyId":"pty_01J0000000000000000000000A"}"#,
        )?
        else {
            panic!("balances filter");
        };
        assert_eq!(by_party.access(), BalancesAccess::ByParty);
        let Some(SettlementQuery::Balances(by_period)) = parse_query(
            "fin.settlement_balances",
            r#"{"bookCode":"RSBU","currency":"RUB","periodId":"2026-03"}"#,
        )?
        else {
            panic!("balances filter");
        };
        assert_eq!(by_period.access(), BalancesAccess::ByPeriod);
        let Some(SettlementQuery::Balances(scan)) = parse_query(
            "fin.settlement_balances",
            r#"{"bookCode":"RSBU","currency":"RUB"}"#,
        )?
        else {
            panic!("balances filter");
        };
        assert_eq!(scan.access(), BalancesAccess::Scan);
        assert!(parse(r#"{"pageSize":0}"#).is_err());
        assert!(parse(r#"{"cursor":"nope"}"#).is_err());
        Ok(())
    }
}
