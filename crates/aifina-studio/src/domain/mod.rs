//! Metadata declarations.
pub mod catalog_guard;
pub mod form_session;
pub mod grid_window;
pub mod key_ledger_reconciler;
pub mod metadata_kernel;
pub mod schema_builder;
pub mod slot_guard;

use aifina_core::ProblemDetails;

pub(crate) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
}

pub(crate) fn ir_problem(code: &str) -> ProblemDetails {
    let mut error = invalid(code).with_status(422);
    error.problem_type = format!("urn:aifina:problem:studio:{}", code.to_ascii_lowercase());
    error.code = code.into();
    error
}
