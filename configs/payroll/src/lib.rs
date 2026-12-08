//! `M1 HR Lite` (`configs/payroll`, Layer 8 DAG): canonical `hr_person != hr_employment`,
//! 2D `pay_calc_register` (zero `ALTER TABLE` to Phase 11 ZUP), NPD 24-month ban, EFS-1 outbox,
//! and idempotent external 1C:ZUP 3.1 reflection import (`ADR-047`).

#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod domain;
pub mod ports;
