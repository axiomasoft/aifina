//! State and effects of authenticated SFR SEDO insurance-case messages.

pub mod approval;
pub mod delivery;

pub use aifina_pack_ru_connector::sedo::{CaseState, Message, Phase, Transition};

pub(crate) fn conflict(why: &str) -> aifina_core::ProblemDetails {
    aifina_core::ProblemDetails::from_code("aifina.payroll.sedo_conflict", why).with_status(409)
}
