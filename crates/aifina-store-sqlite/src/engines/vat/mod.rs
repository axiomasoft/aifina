//! RU VAT 2026 pure services: `76.AV` coordinator, Books 1137 / PP No. 26, and Dual-DB SQL repo.

#![forbid(unsafe_code)]

/// Pure operational book planners for advance receipt & clearing.
pub mod advance_book_planner;
mod advance_clearing;
mod advance_rebooking;
mod advance_reclassification;
mod advance_unallocation;
/// Pure `AdvanceVatCoordinatorPort` implementation + line 5b / col 11a / col 7a builders.
pub mod advance_vat_76_coordinator;
/// Pure host-side DTOs for Art. 170 p. 4 / 4.1 separate VAT evaluation.
pub mod art170_types;
/// Shared Dual-DB enum/error codecs and committed-event rate derivation.
pub mod codec;
mod committed_source;
/// Shared CQRS command dispatcher over `RuVatDispatchPort`.
pub mod dispatch;
mod dispatch_books;
/// Typed CQRS command DTOs and `RuVatDispatchPort`.
pub mod dispatch_dto;
mod gross_clearing;
/// Installed RU VAT pack reads and quarter-end payable turnover.
pub mod pack_storage;
mod purchase_valuation;
/// Authenticated registration on the caller's scoped VAT transaction.
pub mod rounded_advance;
/// Driver-agnostic SQL row/param codecs shared by PG 19 and SQLite3MC adapters.
pub mod row_codec;
/// Settlement provenance and single-use VAT allocation on both stores.
pub mod settlement_pins;
/// Single-source Dual-DB `RuVatDispatchPort`, `SemanticQuery`, and Stage 6V SQL queries.
pub mod sql_dispatch;
/// Single-source Dual-DB `RuVatRepository` over `VatSqlDriver`.
pub mod sql_repo;
/// Shared Stage 6V Art. 170 WASM batch builder and `ru_vat_separate_prop` projection bridge.
pub mod stage_6v_bridge;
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
