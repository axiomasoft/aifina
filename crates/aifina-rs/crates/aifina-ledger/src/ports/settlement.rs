//! Outbound ports for settlement allocation and advance VAT coordination.
//!
//! Pure trait definitions (`#![forbid(unsafe_code)]`, 0 SQL, 0 driver/runtime types).

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid,
    ProblemDetails, RoundingMode,
};

use crate::domain::coa::BookScope;
use crate::domain::settlement::{
    AdvanceVatBasis, AdvanceVatPostingPlan, OpenItem, PeriodLockState, SettlementAccountMap,
    SettlementBatch, SettlementBatchWithLegs, SettlementLeg, SettlementSide, TaxPeriodLockState,
    VatSheetKind,
};
use crate::ports::coa::CoaRepository;
use crate::ports::dimensions::DimensionSetRepository;
use crate::ports::journal::JournalRepository;

/// One recipient obligation participating in a multi-recipient advance clearing batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchVatClearingRecipient<'a> {
    /// Deterministic recipient open-item ID (used for keyed Hamilton byte-order tie-break).
    pub recipient_id: &'a str,
    /// Principal settled for this recipient.
    pub settle_amount: Money,
    /// Effective posting date for this recipient's VAT entry.
    pub occurred_on: BusinessDate,
    /// VAT tax period (`YYYY-Qn`).
    pub vat_period: String,
    /// VAT register sheet kind.
    pub vat_sheet_kind: VatSheetKind,
}

/// Pure coordinator port decoupling core settlement clearing from jurisdiction tax packs.
///
/// Implemented in P3.4 by [`crate::domain::settlement::PinnedAdvanceVatCoordinator`] over stored
/// advance bases, and implemented in P4.2 by `aifina-tax` + country `.atcp` packs.
pub trait AdvanceVatCoordinatorPort {
    /// Computes opening advance VAT and GL delta plan when an economic advance is created.
    fn on_advance_opened(
        &self,
        side: SettlementSide,
        advance_amount: Money,
        occurred_on: BusinessDate,
        basis: Option<&AdvanceVatBasis>,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails>;

    /// Computes telescopic VAT deduction (AR) or restoration (AP) when an advance is cleared.
    #[allow(clippy::too_many_arguments)]
    fn on_advance_cleared(
        &self,
        advance: &OpenItem,
        settle_amount: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails>;

    /// Computes multi-recipient VAT deductions/restorations from a single advance using keyed
    /// Hamilton largest-remainder allocation `(remainder DESC, weight DESC, recipient_id ASC)`.
    fn on_advance_cleared_batch(
        &self,
        advance: &OpenItem,
        recipients: &[BatchVatClearingRecipient<'_>],
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<Vec<AdvanceVatPostingPlan>, ProblemDetails>;

    /// Computes red storno of an earlier advance VAT posting during open-period `retro_reclass`.
    #[allow(clippy::too_many_arguments)]
    fn on_advance_reclassified_storno(
        &self,
        advance: &OpenItem,
        reclass_amount: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails>;
}

/// Filter for reading open items or active batches within one contract scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementScopeFilter {
    /// Target book scope (`RSBU` or `MGMT`).
    pub book_code: BookScope,
    /// Counterparty identifier.
    pub party_id: PartyId,
    /// Contract identifier.
    pub contract_id: PrefixedUlid,
    /// Optional currency filter (`None` loads all currencies for cross-currency checks).
    pub currency: Option<CurrencyCode>,
    /// Optional agency principal isolating agent open items.
    pub agency_principal_party_id: Option<PartyId>,
}

/// Transaction-bound repository for settlement locking, open items, batches, and period state.
///
/// Implementations run inside the caller's admitted TX2 (`TenantTx` on PG 19, `BEGIN IMMEDIATE` on SQLite).
#[allow(async_fn_in_trait)]
pub trait SettlementRepository: JournalRepository + CoaRepository + DimensionSetRepository {
    /// Returns the verified organization ID of the active tenant transaction.
    fn org_id(&self) -> OrgId;

    /// Returns the verified `TenantCtx` of the active tenant transaction.
    fn tenant_ctx(&self) -> &aifina_core::TenantCtx;

    /// Acquires transaction-scoped contract advisory locks strictly in the supplied C-order.
    ///
    /// - PG 19: `SELECT pg_advisory_xact_lock(hashtextextended($1, 0))` per key (0 session locks).
    /// - SQLite: verifies active `BEGIN IMMEDIATE` single-writer transaction.
    async fn lock_contracts(&mut self, ordered_keys: &[String]) -> Result<(), ProblemDetails>;

    /// Loads all open items matching `filter` ordered by `economic_date ASC, id ASC`.
    async fn load_scope_open_items(
        &mut self,
        filter: &SettlementScopeFilter,
    ) -> Result<Vec<OpenItem>, ProblemDetails>;

    /// Loads a single open item by ID in the current organization.
    async fn load_open_item(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<Option<OpenItem>, ProblemDetails>;

    /// Loads all active (not yet unallocated) settlement batches touching `filter`.
    async fn load_active_batches_for_scope(
        &mut self,
        filter: &SettlementScopeFilter,
    ) -> Result<Vec<SettlementBatchWithLegs>, ProblemDetails>;

    /// Loads one settlement batch with its ordered legs and unallocation flag.
    async fn load_batch(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<Option<SettlementBatchWithLegs>, ProblemDetails>;

    /// Reads the financial period lock status for `(book_code, YYYY-MM)` (defaults to `Open` if absent).
    async fn load_period_lock(
        &mut self,
        book: BookScope,
        period_id: &str,
    ) -> Result<PeriodLockState, ProblemDetails>;

    /// Reads the tax period lock status for `(tax_regime, period_id)` (defaults to `Open` if absent).
    async fn load_tax_period_lock(
        &mut self,
        tax_regime: &str,
        period_id: &str,
    ) -> Result<TaxPeriodLockState, ProblemDetails>;

    /// Returns the original declaration period and current sheet for a booked VAT allocation.
    async fn settlement_vat_reversal_sheet(
        &mut self,
        batch_id: &PrefixedUlid,
    ) -> Result<Option<(String, VatSheetKind)>, ProblemDetails>;

    /// Moves a registered deduction to an exact replacement leg for the same rewound obligation.
    async fn rebook_settlement_vat(
        &mut self,
        original: &PrefixedUlid,
        replacement: &PrefixedUlid,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;

    /// Resolves the earliest open business date `>= on_or_after` for `book`.
    async fn find_first_open_date(
        &mut self,
        book: BookScope,
        on_or_after: BusinessDate,
    ) -> Result<BusinessDate, ProblemDetails>;

    /// Inserts a newly opened item (database trigger enforces `open == orig` and `status = 'OPEN'`).
    async fn insert_open_item(&mut self, item: &OpenItem) -> Result<(), ProblemDetails>;

    /// Inserts an immutable WORM settlement batch and all `1..=expected_legs` legs atomically.
    /// An unallocation also restores any booked VAT and records the statutory inverse against its sealed entry.
    async fn insert_settlement_batch(
        &mut self,
        batch: &SettlementBatch,
        legs: &[SettlementLeg],
    ) -> Result<(), ProblemDetails>;

    /// Verifies that referenced `party_id`, `contract_id`, and optional `agency_principal_party_id`
    /// all belong to the current organization.
    async fn verify_scope_ownership(
        &mut self,
        party_id: &PartyId,
        contract_id: &PrefixedUlid,
        agency_principal_party_id: Option<&PartyId>,
    ) -> Result<(), ProblemDetails>;

    /// Resolves the posting group ID that owns a sealed journal entry ID.
    async fn group_id_for_entry(
        &mut self,
        entry_id: &JournalEntryId,
    ) -> Result<JournalEntryId, ProblemDetails>;

    /// Loads the organization's authoritative CoA role-to-code mapping configured via `ledger.coa.manage`.
    async fn load_settlement_account_map(
        &mut self,
    ) -> Result<Option<SettlementAccountMap>, ProblemDetails>;

    /// Persists the organization's authoritative CoA role-to-code mapping (`fin_settlement_account_role`).
    async fn save_settlement_account_map(
        &mut self,
        accounts: &SettlementAccountMap,
        updated_at_ms: i64,
    ) -> Result<(), ProblemDetails>;

    /// Loads positive restoration `(clearing_entry_id, vat_deduction_entry_id)` entries created by
    /// prior `UNALLOCATION` reversals of `retro_reclass` batches touching `open_item_id`.
    async fn load_reclass_restorations(
        &mut self,
        open_item_id: &PrefixedUlid,
    ) -> Result<Vec<(JournalEntryId, Option<JournalEntryId>)>, ProblemDetails>;

    /// Returns cumulative `(cum_amount_minor, cum_base_minor)` already consumed from `fin_storno_ceiling`
    /// for `line_id` (`(0, 0)` when no storno has referenced `line_id` yet).
    async fn load_line_storno_used(
        &mut self,
        line_id: &PrefixedUlid,
    ) -> Result<(i64, i64), ProblemDetails>;
}
