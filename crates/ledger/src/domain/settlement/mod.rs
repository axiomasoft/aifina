//! Pure settlement allocation domain: open items, 4-component telescopic clearing,
//! deterministic C-order contract lock keys, 3 append-only clearing modes, and pinned advance VAT.

pub mod chronological;
pub mod contract_lock;
pub mod enums;
pub mod matcher;
pub mod period_enums;
pub mod pinned_advance_vat;
pub mod telescopic_vat;
pub mod types;

pub use chronological::{
    ChronologicalFact, ChronologicalFactKind, ChronologicalMatch, ChronologicalOutcome,
    simulate_chronological_fifo,
};
pub use contract_lock::{ContractAdvisoryLock, ContractLockKey};
pub use matcher::{
    ReclassDateDecision, ReclassDateRouter, SettlementMatcher, SettlementScopeKey,
    verify_inv_settle_zero,
};
pub use pinned_advance_vat::{
    AdvanceVatGlDelta, AdvanceVatPostingPlan, BatchVatClearingRecipient,
    PinnedAdvanceVatCoordinator,
};
pub use telescopic_vat::TelescopicVatAllocator;
pub use types::{
    AdvanceVatBasis, AllocationMode, FxSettlementMode, OpenItem, OpenItemKind, OpenItemStatus,
    PeriodLockState, ReclassPolicy, SettlementAccountMap, SettlementBatch, SettlementBatchKind,
    SettlementBatchWithLegs, SettlementLeg, SettlementLegRole, SettlementSide, TaxPeriodLockState,
    VatSheetKind,
};

use aifina_core::ProblemDetails;

pub(crate) fn invalid_settlement(code: &str, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into()).with_status(422)
}

pub(crate) fn conflict_settlement(code: &str, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into()).with_status(409)
}

pub(crate) fn neg_money(m: aifina_core::Money) -> Result<aifina_core::Money, ProblemDetails> {
    let minor = m
        .minor
        .checked_neg()
        .ok_or_else(|| invalid_settlement("aifina.ledger.amount_overflow", "negation overflow"))?;
    aifina_core::Money::new(minor, m.currency)
        .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))
}
