//! State and effects of authenticated SFR SEDO insurance-case messages.

pub mod approval;
pub mod delivery;
pub mod state;

pub use state::{CaseState, Message, Phase, Transition, transition};

pub(crate) fn conflict(why: &str) -> kernel::ProblemDetails {
    kernel::ProblemDetails::from_code("aifina.payroll.sedo_conflict", why).with_status(409)
}
