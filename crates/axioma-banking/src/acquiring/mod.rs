//! Universal acquiring settlement reconciliation: integer subset-sum shift matcher,
//! 4-tier receipt allocator, Dual-DB match persistence, and provider adjustment math.

pub mod evidence;
pub mod reconciliation_engine;
pub mod settlement;
pub mod subset_sum_solver;

use aifina_core::{Money, MoneyError};
use thiserror::Error;

use crate::domain::AcquiringSlipItem;

/// Invalid source evidence. Valid but inconclusive evidence produces a hold.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AcquiringError {
    /// Duplicate shift identity or nonpositive expected net.
    #[error("duplicate shift identity or nonpositive expected net")]
    InvalidShift,
    /// Slip cannot establish valid settlement economics.
    #[error("invalid slip identity, gross or fee")]
    InvalidSlip,
    /// Mixed currencies, invalid dates, or checked integer overflow.
    #[error(transparent)]
    Money(#[from] MoneyError),
}

/// Validates and computes exact integer net amount (`gross - fee`) for an [`AcquiringSlipItem`].
pub fn slip_net_amount(
    slip_id: &str,
    gross_amount: Money,
    fee_amount: Money,
) -> Result<Money, AcquiringError> {
    if slip_id.trim().is_empty() || gross_amount.minor <= 0 || fee_amount.minor < 0 {
        return Err(AcquiringError::InvalidSlip);
    }
    let gross = Money::new(gross_amount.minor, gross_amount.currency)?;
    let net = gross.checked_sub(fee_amount)?;
    if net.minor < 0 {
        return Err(AcquiringError::InvalidSlip);
    }
    Ok(net)
}

/// Convenience wrapper for [`AcquiringSlipItem`].
pub fn slip_item_net(slip: &AcquiringSlipItem) -> Result<Money, AcquiringError> {
    slip_net_amount(&slip.slip_id, slip.gross_amount, slip.fee_amount)
}
