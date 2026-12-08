//! Daily settlement and general-ledger balance reconciliation.
use aifina_core::{MoneyError, WireMoney};

/// Independent statement arithmetic and ledger variances.
#[derive(Debug, PartialEq, Eq)]
pub struct DailyBalance {
    /// Computed closing minus bank closing.
    pub movement_variance: WireMoney,
    /// Bank closing minus GL closing.
    pub gl_variance: WireMoney,
}
impl DailyBalance {
    /// Stable reconciliation outcome.
    pub fn status(&self) -> &'static str {
        if self.movement_variance.minor == 0 && self.gl_variance.minor == 0 {
            "RECONCILED"
        } else {
            "GAP_DETECTED"
        }
    }
}

/// Reconciles the bank's daily flow and closing balance against the GL.
pub struct DailyBalanceReconciler;
impl DailyBalanceReconciler {
    /// Compare exact totals in the account currency, preserving both independent gaps.
    pub fn reconcile(
        opening: WireMoney,
        inflow: WireMoney,
        outflow: WireMoney,
        closing: WireMoney,
        gl_closing: WireMoney,
    ) -> Result<DailyBalance, MoneyError> {
        let ccy = opening.currency;
        let inf = inflow.minor_in(ccy)?;
        let out = outflow.minor_in(ccy)?;
        let close = closing.minor_in(ccy)?;
        let gl = gl_closing.minor_in(ccy)?;
        for movement in [inf, out] {
            if movement < 0 {
                return Err(MoneyError::AmountOutOfRange(movement));
            }
        }
        let difference = |n: i128| {
            i64::try_from(n)
                .map(|minor| WireMoney::new(minor, ccy))
                .map_err(|_| MoneyError::Overflow)
        };
        Ok(DailyBalance {
            movement_variance: difference(
                i128::from(opening.minor) + i128::from(inf) - i128::from(out) - i128::from(close),
            )?,
            gl_variance: difference(i128::from(close) - i128::from(gl))?,
        })
    }
}
