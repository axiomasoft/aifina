//! Typed filters, result rows and selectors for settlement and FX read views.

use aifina_core::{CurrencyCode, JournalEntryId, Money, PartyId, PrefixedUlid};
use serde::{Deserialize, Serialize};

use crate::domain::coa::BookScope;
use crate::domain::settlement::OpenItemStatus;
use crate::ports::fx::FxRevaluationQueryFilter;
use crate::ports::pagination::{AccountCursor, CreatedCursor, OpenItemCursor, PageSize};

/// Filter for `fin.open_items`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenItemsFilter {
    /// Optional book scope. Omit to include open items from every book in the organization.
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
