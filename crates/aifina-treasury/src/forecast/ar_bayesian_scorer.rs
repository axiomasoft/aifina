//! Posterior predictive collection scenarios for a single open invoice.
use super::query::{CashGapForecastQuery, Quantiles, unsigned};
use crate::bdds_guard::invalid;
use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails, RoundingMode, div_rounded};

/// Payer history observed at the forecast cut-off and amount remaining on the invoice.
pub struct Receivable {
    /// Open invoice identifier.
    pub source_id: PrefixedUlid,
    /// Original contractual due date for the ageing cutoff.
    pub due_day: BusinessDate,
    /// Expected date of the incremental cash receipt.
    pub collection_day: BusinessDate,
    /// Unsettled invoice amount.
    pub open: Money,
    /// Historical payments collected by the expected date.
    pub collected: u32,
    /// Historical payments that missed that date.
    pub missed: u32,
    /// Recoverable fraction conditional on collection, in parts per billion.
    pub recovery_rate_nano: u32,
    /// Explicit monetary rounding rule for that fraction.
    pub rounding: RoundingMode,
    /// Payer is subject to an active Art. 76 freeze.
    pub art76: bool,
    /// Payer has a red ZSK risk designation.
    pub red_zsk: bool,
}

/// Beta(1,1) prior updated with the payer's observed successes and misses.
pub struct ArBayesianCollectionScorer;

impl ArBayesianCollectionScorer {
    /// Invert the posterior predictive two-point CDF (zero or recoverable cash).
    pub fn score(
        query: &CashGapForecastQuery,
        row: &Receivable,
    ) -> Result<Quantiles, ProblemDetails> {
        let open = unsigned(row.open, query.currency)?;
        if row.recovery_rate_nano > 1_000_000_000 {
            return Err(invalid("Recovery rate exceeds one"));
        }
        let age = row
            .due_day
            .inner()
            .until(query.as_of_day.inner())
            .map_err(invalid)?
            .get_days();
        if age > 45 || row.art76 || row.red_zsk {
            return Quantiles::from_minor([0; 3], query.currency);
        }
        let recoverable = div_rounded(
            open * i128::from(row.recovery_rate_nano),
            1_000_000_000,
            row.rounding,
        )
        .map_err(invalid)?
        .min(open);
        let failures = 1 + i128::from(row.missed);
        let observations = failures + 1 + i128::from(row.collected);
        let values = [10, 50, 90].map(|percent| {
            if percent * observations <= 100 * failures {
                0
            } else {
                recoverable
            }
        });
        Quantiles::from_minor(values, query.currency)
    }
}
