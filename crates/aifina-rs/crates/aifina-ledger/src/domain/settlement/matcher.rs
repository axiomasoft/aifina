//! Pure FIFO matching, targeted allocation validation, `ReclassDateRouter`, and `INV-SETTLE-ZERO`.

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, OrgId, PartyId, PrefixedUlid, ProblemDetails};

use crate::domain::coa::BookScope;

use super::types::{
    AllocationMode, OpenItem, OpenItemKind, OpenItemStatus, PeriodLockState, ReclassPolicy,
    SettlementSide, TaxPeriodLockState, VatSheetKind,
};
use super::{conflict_settlement, invalid_settlement};

/// Homogeneous settlement isolation group.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SettlementScopeKey {
    /// Owning organization.
    pub org_id: OrgId,
    /// Accounting book (`RSBU` or `MGMT`).
    pub book_code: BookScope,
    /// Counterparty contour (`AR` or `AP`).
    pub side: SettlementSide,
    /// Counterparty ID.
    pub party_id: PartyId,
    /// Contract ID.
    pub contract_id: PrefixedUlid,
    /// Settlement currency.
    pub currency: CurrencyCode,
    /// Optional agency principal (isolates agent items from own obligations).
    pub agency_principal_party_id: Option<PartyId>,
}

impl SettlementScopeKey {
    /// Extracts the homogeneous scope key of an open item.
    #[must_use]
    pub fn from_item(item: &OpenItem) -> Self {
        Self {
            org_id: item.org_id.clone(),
            book_code: item.book_code,
            side: item.item_kind.side(),
            party_id: item.party_id.clone(),
            contract_id: item.contract_id.clone(),
            currency: item.currency,
            agency_principal_party_id: item.agency_principal_party_id.clone(),
        }
    }
}

/// Output of [`ReclassDateRouter::decide`] for a late document dated on or before an existing advance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclassDateDecision {
    /// Selected DRMD policy (`RewindFull` vs `OpenRemainderOnly`).
    pub policy: ReclassPolicy,
    /// Allocation mode (`RetroReclass` when open, `ClearingEntry` when closed).
    pub mode: AllocationMode,
    /// Effective journal date for the clearing/reclassification entry.
    pub clearing_occurred_on: BusinessDate,
    /// VAT register sheet kind (`Main` when VAT period open, `AdditionalSheet` when filed).
    pub vat_sheet_kind: VatSheetKind,
    /// VAT period targeted by the adjustment (`YYYY-Qn`).
    pub vat_period: String,
}

/// Routes retrospective reclassification according to financial & tax period lock states.
pub struct ReclassDateRouter;

impl ReclassDateRouter {
    /// Selects `REWIND_FULL` (4-leg `retro_reclass` on `advance_date`) when both financial and tax
    /// periods of the advance and invoice are open; otherwise selects `OPEN_REMAINDER_ONLY`
    /// (2-leg `clearing_entry` on `first_open_date`, routing closed-quarter VAT to `additional_sheet`).
    #[must_use]
    pub fn decide(
        advance_date: BusinessDate,
        invoice_period_lock: PeriodLockState,
        advance_period_lock: PeriodLockState,
        advance_vat_lock: TaxPeriodLockState,
        first_open_date: BusinessDate,
        advance_vat_period: String,
        open_vat_period: String,
    ) -> ReclassDateDecision {
        let periods_open = invoice_period_lock.is_open_for_rewind()
            && advance_period_lock.is_open_for_rewind()
            && advance_vat_lock == TaxPeriodLockState::Open;
        if periods_open {
            ReclassDateDecision {
                policy: ReclassPolicy::RewindFull,
                mode: AllocationMode::RetroReclass,
                clearing_occurred_on: advance_date,
                vat_sheet_kind: VatSheetKind::Main,
                vat_period: advance_vat_period,
            }
        } else if advance_vat_lock == TaxPeriodLockState::FiledLocked {
            ReclassDateDecision {
                policy: ReclassPolicy::OpenRemainderOnly,
                mode: AllocationMode::ClearingEntry,
                clearing_occurred_on: first_open_date,
                vat_sheet_kind: VatSheetKind::AdditionalSheet,
                vat_period: advance_vat_period,
            }
        } else {
            ReclassDateDecision {
                policy: ReclassPolicy::OpenRemainderOnly,
                mode: AllocationMode::ClearingEntry,
                clearing_occurred_on: first_open_date,
                vat_sheet_kind: VatSheetKind::Main,
                vat_period: open_vat_period,
            }
        }
    }
}

/// Pure targeted + FIFO candidate planner.
pub struct SettlementMatcher;

impl SettlementMatcher {
    /// Orders eligible open items strictly by targeted item first (if supplied), then FIFO
    /// `economic_date ASC, id ASC` (byte/C order).
    ///
    /// Rejects `target_item_id` if it does not exist in `candidates` or belongs to a different
    /// `(org, book, side, party, contract, currency, agency_principal)` scope.
    pub fn select_candidates<'a>(
        scope: &SettlementScopeKey,
        expected_kind: OpenItemKind,
        candidates: &'a [OpenItem],
        target_item_id: Option<&PrefixedUlid>,
    ) -> Result<Vec<&'a OpenItem>, ProblemDetails> {
        let mut eligible: Vec<&'a OpenItem> = candidates
            .iter()
            .filter(|item| {
                item.status == OpenItemStatus::Open
                    && item.open_amount.minor > 0
                    && item.item_kind == expected_kind
                    && SettlementScopeKey::from_item(item) == *scope
            })
            .collect();

        eligible.sort_by(|a, b| {
            a.economic_date
                .cmp(&b.economic_date)
                .then_with(|| a.id.as_str().as_bytes().cmp(b.id.as_str().as_bytes()))
        });

        if let Some(target_id) = target_item_id {
            let pos = eligible
                .iter()
                .position(|item| &item.id == target_id)
                .ok_or_else(|| {
                    invalid_settlement(
                        "aifina.ledger.invalid_target_open_item",
                        format!(
                            "ERR_INVALID_TARGET_OPEN_ITEM: target `{target_id}` is not an open `{}` in this scope",
                            expected_kind.as_str()
                        ),
                    )
                })?;
            let targeted = eligible.remove(pos);
            eligible.insert(0, targeted);
        }

        Ok(eligible)
    }

    /// Determines clearing mode between an invoice/bill and an advance/payment date.
    ///
    /// Same-day precedence (`d_inv == d_pay`): obligation precedes payment -> `DirectOnPay` /
    /// `RetroReclass` (when invoice arrives after payment), never `ClearingEntry`.
    #[must_use]
    pub fn is_chronological_advance(
        advance_date: BusinessDate,
        invoice_date: BusinessDate,
    ) -> bool {
        advance_date < invoice_date
    }
}

/// Verifies `INV-SETTLE-ZERO` across every homogeneous scope group.
pub fn verify_inv_settle_zero(items: &[OpenItem]) -> Result<(), ProblemDetails> {
    let mut totals: BTreeMap<SettlementScopeKey, (i128, i128)> = BTreeMap::new();
    for item in items {
        if item.status != OpenItemStatus::Open || item.open_amount.minor == 0 {
            continue;
        }
        let key = SettlementScopeKey::from_item(item);
        let entry = totals.entry(key).or_insert((0, 0));
        if item.item_kind.is_obligation() {
            entry.0 = entry
                .0
                .checked_add(i128::from(item.open_amount.minor))
                .ok_or_else(|| {
                    invalid_settlement("aifina.ledger.amount_overflow", "obligation sum overflow")
                })?;
        } else if item.item_kind.is_advance() {
            entry.1 = entry
                .1
                .checked_add(i128::from(item.open_amount.minor))
                .ok_or_else(|| {
                    invalid_settlement("aifina.ledger.amount_overflow", "advance sum overflow")
                })?;
        }
    }
    for (scope, (obligations, advances)) in totals {
        if obligations > 0 && advances > 0 {
            return Err(conflict_settlement(
                "aifina.ledger.inv_settle_zero_violation",
                format!(
                    "INV-SETTLE-ZERO violated for contract `{}` ({}): open obligations={} and open advances={}",
                    scope.contract_id, scope.currency, obligations, advances
                ),
            ));
        }
    }
    Ok(())
}
