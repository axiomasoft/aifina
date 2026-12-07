//! Shared domain coordinates and exact monetary allocation primitives.
pub mod money_allocation;
pub mod temporal;

pub use money_allocation::{AllocationError, MoneyAllocation, PlannedTargetDelta, TargetBucket};
