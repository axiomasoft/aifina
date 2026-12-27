//! Pure TKS document preparation. Signing and transmission belong to the port.

pub mod approval;
pub mod authority;
pub mod delivery;
pub mod demand_504_builder;
mod demands;
pub mod history;
pub mod mchd_envelope;
pub mod operator;
pub mod receipt_events;
pub mod submission_orchestrator;

use aifina_core::ProblemDetails;

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_input", detail.to_string()).with_status(422)
}
