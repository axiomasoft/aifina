//! Prior-year tax base correction under independently pinned tax-year policies.
use super::{five_date_vector::anniversary, invalid};
use aifina_core::{
    BusinessDate, Money, ProblemDetails, RationalRate, RoundingMode, apply_rational_rate,
};

/// Persisted facts required to determine the permitted declaration.
#[derive(Debug, Clone, Copy)]
pub struct Art54ProfitTaxBarrier {
    /// Taxable profit in the year of the error.
    pub original_base: Money,
    /// Projected taxable profit for the current year.
    pub current_base: Money,
    /// Rate effective in the original year.
    pub original_rate: RationalRate,
    /// Rate effective at detection.
    pub current_rate: RationalRate,
    /// Evidenced date of payment of the original tax.
    pub paid_on: BusinessDate,
    /// Calendar validity of an overpayment claim.
    pub claim_years: i16,
    /// Rounding rule of the pinned pack.
    pub rounding: RoundingMode,
}
/// Effect on the current assessment or signed adjustment to the original declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum TaxTreatment {
    /// Current-year deductible amount.
    CurrentExpense(Money),
    /// Signed historical amendment.
    Amended {
        /// Delta to taxable profit.
        base: Money,
        /// Tax assessed at the original rate.
        tax: Money,
    },
}
impl Art54ProfitTaxBarrier {
    /// Positive input is a forgotten expense; negative is forgotten income.
    pub fn evaluate_past_year_expense(
        &self,
        expense: Money,
        original: BusinessDate,
        detected: BusinessDate,
    ) -> Result<TaxTreatment, ProblemDetails> {
        if original.inner().year() >= detected.inner().year()
            || expense.minor == 0
            || [self.original_base, self.current_base]
                .iter()
                .any(|base| base.currency != expense.currency)
            || [self.original_rate, self.current_rate]
                .iter()
                .any(|rate| rate.den() <= 0 || rate.num() < 0)
        {
            return Err(invalid("invalid prior-year assessment facts"));
        }
        let expires = anniversary(self.paid_on, self.claim_years)?;
        if expense.minor > 0
            && self.original_base.minor > 0
            && self.current_base.minor > 0
            && i128::from(self.current_rate.num()) * i128::from(self.original_rate.den())
                <= i128::from(self.original_rate.num()) * i128::from(self.current_rate.den())
            && (self.paid_on..=expires).contains(&detected)
        {
            return Ok(TaxTreatment::CurrentExpense(expense));
        }
        let base = Money::zero(expense.currency)
            .checked_sub(expense)
            .map_err(invalid)?;
        let tax = Money::new(
            apply_rational_rate(base.minor, self.original_rate, self.rounding).map_err(invalid)?,
            base.currency,
        )
        .map_err(invalid)?;
        Ok(TaxTreatment::Amended { base, tax })
    }
}
