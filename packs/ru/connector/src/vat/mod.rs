//! RU VAT 2026 pure services: `76.AV` coordinator and Books 1137 / PP No. 26 service.

#![forbid(unsafe_code)]

/// Pure operational book planners for advance receipt & clearing.
pub mod advance_book_planner;
/// Pure `AdvanceVatCoordinatorPort` implementation + line 5b / col 11a / col 7a builders.
pub mod advance_vat_76_coordinator;
/// Pure 4-date cutoff, deduction cap, OS/NMA lock, Section 3 rounding, and Stage 6V bridge.
pub mod vat_books_1137_service;

pub use advance_vat_76_coordinator::{
    AdvanceClearBookPlan, AdvanceOpenBookPlan, RuAdvanceVat76Coordinator,
    build_col_7a_shipment_ref, build_line_5b_and_col_11a,
};
pub use vat_books_1137_service::{
    DeductionClaimCheck, DeductionOriginKind, FourDateCutoffDecision, FourDateCutoffInput,
    Section3RoundingEntry, VatBooks1137Service, vat_period_for_date,
};
