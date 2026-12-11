//! RU government transport gateways: TKS, SEDO, EAEU, AUSN bank-markup
//! outbox, Art. 54.1 registries, and CRPT/RNPT trade traceability.
#![forbid(unsafe_code)]

pub mod art54_1_ru_registries;
pub mod ausn_bank_markup_outbox;
pub mod eaeu;
pub mod gateways;
pub mod sedo;
pub mod tks;
pub mod trade_traceability;

pub use gateways::{RuGovGatewayConfig, RuGovGatewayPlugin, register_ru_gov_gateways};

use aifina_core::ProblemDetails;

pub(crate) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_input", detail.to_string()).with_status(422)
}

pub(crate) fn bad_pack(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.pack.invalid_payload", detail.to_string()).with_status(422)
}
