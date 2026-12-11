//! Provider settlement adjustments verification and net-basis math (zero country GL codes).

use aifina_core::{CurrencyCode, Money, ProblemDetails, WireMoney};
use serde::{Deserialize, Serialize};

use crate::storage::invalid_request;

/// Provider-reported settlement adjustments applied between sales gross-less-fee and bank payout.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementAdjustments {
    /// Nonnegative customer refunds deducted by acquirer.
    pub refunds: Option<WireMoney>,
    /// Nonnegative chargebacks deducted by acquirer.
    pub chargebacks: Option<WireMoney>,
    /// Nonnegative representments credited back by acquirer.
    pub representments: Option<WireMoney>,
    /// Nonnegative rolling reserve hold deducted by acquirer.
    pub reserve_hold: Option<WireMoney>,
    /// Nonnegative rolling reserve release credited by acquirer.
    pub reserve_release: Option<WireMoney>,
    /// Signed prior-day carry-in balance.
    pub carry_in: Option<WireMoney>,
    /// Signed next-day carry-out balance.
    pub carry_out: Option<WireMoney>,
}

impl SettlementAdjustments {
    /// Extracts exact integer minor-unit adjustment amounts in `currency`,
    /// rejecting mismatched currencies or negative unsigned adjustment fields.
    pub fn minor_amounts(&self, currency: CurrencyCode) -> Result<[i64; 7], ProblemDetails> {
        let mut amounts = [0i64; 7];
        for (idx, (slot, field)) in amounts
            .iter_mut()
            .zip([
                self.refunds,
                self.chargebacks,
                self.representments,
                self.reserve_hold,
                self.reserve_release,
                self.carry_in,
                self.carry_out,
            ])
            .enumerate()
        {
            *slot = field
                .unwrap_or_else(|| Money::zero(currency).into())
                .minor_in(currency)
                .map_err(invalid_request)?;
            if idx < 5 && *slot < 0 {
                return Err(invalid_request("negative acquiring adjustment"));
            }
        }
        Ok(amounts)
    }

    /// Returns `true` when all seven adjustment components are zero.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        [
            self.refunds,
            self.chargebacks,
            self.representments,
            self.reserve_hold,
            self.reserve_release,
            self.carry_in,
            self.carry_out,
        ]
        .into_iter()
        .all(|field| field.is_none_or(|m| m.minor == 0))
    }
}

/// Converts a bank payout back to the pure sales-less-fee basis required by the slip matcher
/// using exact checked `i128` intermediate arithmetic.
pub fn unadjust_settlement_payout(
    payout: Money,
    adjustments: [i64; 7],
) -> Result<Money, ProblemDetails> {
    let [
        refunds,
        chargebacks,
        representments,
        hold,
        release,
        carry_in,
        carry_out,
    ] = adjustments.map(i128::from);
    let basis = i128::from(payout.minor) + refunds + chargebacks - representments + hold
        - release
        - carry_in
        + carry_out;
    let minor = i64::try_from(basis).map_err(invalid_request)?;
    Money::new(minor, payout.currency).map_err(invalid_request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unadjust_restores_pure_sales_less_fee_basis() -> Result<(), Box<dyn std::error::Error>> {
        let ccy = CurrencyCode::parse("USD")?;
        let adj = SettlementAdjustments {
            refunds: Some(WireMoney::new(200, ccy)),
            chargebacks: Some(WireMoney::new(50, ccy)),
            representments: Some(WireMoney::new(25, ccy)),
            reserve_hold: Some(WireMoney::new(100, ccy)),
            reserve_release: Some(WireMoney::new(40, ccy)),
            carry_in: Some(WireMoney::new(10, ccy)),
            carry_out: Some(WireMoney::new(15, ccy)),
        };
        let amounts = adj.minor_amounts(ccy)?;
        let basis = unadjust_settlement_payout(Money::new(1_000, ccy)?, amounts)?;
        // 1000 + 200 + 50 - 25 + 100 - 40 - 10 + 15 = 1290
        assert_eq!(basis.minor, 1_290);
        Ok(())
    }
}
