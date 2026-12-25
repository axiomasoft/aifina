//! Civil-date routing for financial periods, tax registers and late costs.
pub mod art54_profit_tax_barrier;
pub mod delta_costing_allocator;
pub mod fiscal_calendar;
pub mod five_date_vector;
pub mod late_date_decision;
pub mod late_document_router;
pub mod late_posting_receipt;
pub mod period_lock_state_machine;
pub mod statutory_policy;
pub mod vat_lineage_types;
pub mod vat_registration;

pub use fiscal_calendar::{AccountingPeriod, AccountingPeriodKind, FiscalCalendar};

use aifina_core::ProblemDetails;

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.ledger.invalid_period_route", detail.to_string())
}
