//! Fast unit tests for `M1 HR Lite`: person!=employment dedup, EFS-1 deadlines + bound
//! `HumanActorProof` + confirmed `EgressPort` delivery, salary proration (`Money` wire),
//! NPD 24m ban + `EgressPort` receipt verification, and idempotent ZUP reflection import.

#![forbid(unsafe_code)]

#[path = "payroll_lite/employment_and_efs1.rs"]
mod employment_and_efs1;
#[path = "payroll_lite/mock_repo.rs"]
mod mock_repo;
#[path = "payroll_lite/npd_and_zup.rs"]
mod npd_and_zup;
#[path = "payroll_lite/salary_proration.rs"]
mod salary_proration;
