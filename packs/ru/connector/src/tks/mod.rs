//! Pure TKS document preparation. Signing and transmission belong to the port.

pub mod demand_504_builder;
pub mod mchd_envelope;

use aifina_core::ProblemDetails;

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_input", detail.to_string()).with_status(422)
}
