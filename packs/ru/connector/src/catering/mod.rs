//! Russian restaurant accounting and annual exemption decisions.
pub mod bank;
pub mod eligibility;
#[path = "../../../../../configs/catering/posting.rs"]
pub mod posting;
#[cfg(test)]
mod smoke;
