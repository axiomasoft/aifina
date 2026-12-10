//! Application use cases for `M1 HR Lite` (`configs/payroll`).

pub(crate) mod adjustment;
pub mod earnings;
mod efs1_delivery;
/// Downstream resources exposed by the controlled payroll gateway.
pub mod egress_routes;
/// Pre-transaction controlled egress verification and step-up HumanActorProof binding.
pub mod egress_verify;
/// HR staffing slots, hire/concurrent dedup, termination, and EFS-1 submission.
pub mod hr;
/// M1 payroll runs, salary proration, and NPD payouts.
pub mod payroll;
/// External 1C:ZUP 3.1 reflection importer.
pub mod zup_import;

use aifina_core::{PrefixedUlid, ProblemDetails};

use crate::domain::payroll_err;

pub(crate) fn gen_hr_id(prefix: &str) -> Result<PrefixedUlid, ProblemDetails> {
    PrefixedUlid::generate(prefix)
        .map_err(|e| payroll_err("aifina.payroll.id_gen_failed", e.to_string(), 500))
}
