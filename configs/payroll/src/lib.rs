//! `M1 HR Lite` (`configs/payroll`, Layer 8 DAG): canonical `hr_person != hr_employment`,
//! 2D `pay_calc_register` (zero `ALTER TABLE` to Phase 11 ZUP), NPD 24-month ban, EFS-1 outbox,
//! and idempotent external payroll reflection import (`ADR-047`).

#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod domain;
pub mod earnings;
pub mod payroll_adjustment;
pub mod payroll_attendance;
pub mod payroll_settlement;
pub mod payroll_statutory;
pub mod payroll_tax;
pub mod ports;
pub mod sdk_module;
mod support;

/// Optional Enterprise slots visible in this configuration for the active organization.
pub fn optional_capabilities(active: &[&str]) -> impl Iterator<Item = &'static str> {
    ["ent:project@1.0", "ent:reserve@1.0"]
        .into_iter()
        .filter(move |key| active.contains(key))
}
