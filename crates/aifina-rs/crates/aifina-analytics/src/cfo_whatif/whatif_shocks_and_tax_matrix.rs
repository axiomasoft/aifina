//! Scenario inputs and their effects on the projected ledger.

use super::ephemeral_ledger_overlay::EphemeralLedgerOverlay;
use aifina_core::{MoneyError, RationalRate, RoundingMode, WireMoney, apply_rational_rate};
use std::collections::BTreeMap;

/// Accrue wages for additional staff over the projection horizon.
pub struct HireStaffShock<'a> {
    /// Net change in headcount. A negative value represents staff reductions.
    pub staff: i32,
    /// Projection horizon in months.
    pub months: u32,
    /// Monthly wage per employee in the snapshot currency.
    pub monthly_wage: WireMoney,
    /// Expense account debited for wages.
    pub expense_account: &'a str,
    /// Payroll liability account credited for wages.
    pub payable_account: &'a str,
}

impl HireStaffShock<'_> {
    /// Accrue the total projected payroll in one balanced posting.
    pub fn apply(&self, ledger: &mut EphemeralLedgerOverlay<'_>) -> Result<(), MoneyError> {
        let wages =
            i128::from(self.monthly_wage.minor) * i128::from(self.staff) * i128::from(self.months);
        ledger.post(
            self.expense_account,
            self.payable_account,
            WireMoney::new(
                i64::try_from(wages).map_err(|_| MoneyError::Overflow)?,
                self.monthly_wage.currency,
            ),
        )
    }
}

/// Project the change in sales or purchases from both price and volume.
pub enum PriceVolumeShock<'a> {
    /// Increase or reverse revenue and the matching receivable.
    Sales {
        /// Receivables control account.
        receivable: &'a str,
        /// Sales revenue account.
        revenue: &'a str,
    },
    /// Increase or reverse purchases and the matching payable.
    Purchases {
        /// Cost account used for the purchases.
        cost: &'a str,
        /// Payables control account.
        payable: &'a str,
    },
}

impl PriceVolumeShock<'_> {
    /// Apply the price change to each unit with the specified rounding, then compare turnovers.
    pub fn apply(
        &self,
        ledger: &mut EphemeralLedgerOverlay<'_>,
        unit_price: WireMoney,
        current_units: u32,
        projected_units: u32,
        change: RationalRate,
        rounding: RoundingMode,
    ) -> Result<(), MoneyError> {
        let (debit, credit) = match self {
            Self::Sales {
                receivable,
                revenue,
            } => (receivable, revenue),
            Self::Purchases { cost, payable } => (cost, payable),
        };
        let price = i128::from(unit_price.minor);
        let price_delta = apply_rational_rate(unit_price.minor, change, rounding)?;
        let delta = (price + i128::from(price_delta)) * i128::from(projected_units)
            - price * i128::from(current_units);
        ledger.post(
            debit,
            credit,
            WireMoney::new(
                i64::try_from(delta).map_err(|_| MoneyError::Overflow)?,
                unit_price.currency,
            ),
        )
    }
}

/// Compare initial recognition of a right-of-use asset with a cash or credit purchase.
pub enum LeaseCapexShock<'a> {
    /// Capitalize the present value of the lease against a lease liability.
    Lease {
        /// Right-of-use asset account.
        asset: &'a str,
        /// Lease liability account.
        liability: &'a str,
    },
    /// Capitalize the purchase cost against cash or borrowing.
    Purchase {
        /// Fixed asset account.
        asset: &'a str,
        /// Cash or loan account.
        funding: &'a str,
    },
}

impl LeaseCapexShock<'_> {
    /// Post the recognition amount from the selected financing schedule.
    pub fn apply(
        &self,
        ledger: &mut EphemeralLedgerOverlay<'_>,
        basis: WireMoney,
    ) -> Result<(), MoneyError> {
        let (asset, credit) = match *self {
            Self::Lease { asset, liability } => (asset, liability),
            Self::Purchase { asset, funding } => (asset, funding),
        };
        ledger.post(asset, credit, basis)
    }
}

/// One tax regime's exact rate and statutory rounding rule.
pub struct RegimeRate {
    /// Tax rate on the supplied scenario basis.
    pub rate: RationalRate,
    /// Explicit rounding at the minor-unit boundary.
    pub rounding: RoundingMode,
}

/// Candidate regime rates keyed by their pack-defined regime codes.
pub struct TaxRegimeMatrix(pub BTreeMap<String, RegimeRate>);

impl TaxRegimeMatrix {
    /// Compare all regimes on the same taxable basis.
    pub fn compare(&self, basis: WireMoney) -> Result<BTreeMap<String, WireMoney>, MoneyError> {
        self.0
            .iter()
            .map(|(code, regime)| {
                let minor = apply_rational_rate(basis.minor, regime.rate, regime.rounding)?;
                Ok((code.clone(), WireMoney::new(minor, basis.currency)))
            })
            .collect()
    }
}

/// Switch regimes by replacing the booked accrual with the newly projected tax.
pub struct TaxRegimeShock<'a> {
    /// Accrual already included in the base ledger.
    pub booked: WireMoney,
    /// Projected liability from the scenario matrix.
    pub projected: WireMoney,
    /// Tax expense and liability accounts.
    pub expense: &'a str,
    /// Tax liability control account.
    pub payable: &'a str,
}

impl TaxRegimeShock<'_> {
    /// Post only the change in liability to the scenario.
    pub fn apply(&self, ledger: &mut EphemeralLedgerOverlay<'_>) -> Result<(), MoneyError> {
        let delta = self
            .projected
            .minor_in(self.booked.currency)?
            .checked_sub(self.booked.minor)
            .ok_or(MoneyError::Overflow)?;
        ledger.post(
            self.expense,
            self.payable,
            WireMoney::new(delta, self.booked.currency),
        )
    }
}
