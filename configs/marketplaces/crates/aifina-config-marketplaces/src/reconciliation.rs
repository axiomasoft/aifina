//! Pure reconciliation over unique signed settlement lines and cleared receipts.
use crate::invalid;
use aifina_core::{ProblemDetails, WireMoney};
use std::collections::BTreeMap;

/// Arithmetic decision for a complete report.
#[derive(Debug, PartialEq, Eq)]
pub struct ReportDecision {
    /// Sum of unique signed lines.
    pub calculated: WireMoney,
    /// Control less calculated.
    pub delta: WireMoney,
}
impl ReportDecision {
    /// The writer must also confirm the report has received its final page.
    pub fn allows_posting(&self) -> bool {
        self.delta.minor == 0
    }
}

/// Reject conflicting duplicates and mixed currencies before computing the report delta.
pub fn reconcile_report<'a>(
    control: WireMoney,
    lines: impl IntoIterator<Item = (&'a str, WireMoney)>,
) -> Result<ReportDecision, ProblemDetails> {
    let mut seen = BTreeMap::new();
    let mut sum = 0i128;
    for (key, money) in lines {
        let minor = money.minor_in(control.currency).map_err(invalid)?;
        if let Some(old) = seen.insert(key, minor) {
            if old != minor {
                return Err(invalid("conflicting duplicate report line"));
            }
        } else {
            sum = sum
                .checked_add(i128::from(minor))
                .ok_or_else(|| invalid("sum overflow"))?;
        }
    }
    let amount = |minor| WireMoney::new(minor, control.currency);
    let net = i64::try_from(sum).map_err(invalid)?;
    let delta = i64::try_from(i128::from(control.minor) - sum).map_err(invalid)?;
    Ok(ReportDecision {
        calculated: amount(net),
        delta: amount(delta),
    })
}

/// Status of a bank settlement.
#[derive(Debug, PartialEq, Eq)]
pub enum BankDecision {
    /// All funds accounted for.
    Matched,
    /// Unsettled balance inside the five-banking-day window.
    InTransit(WireMoney),
    /// Overpayment or overdue shortfall.
    Alert(WireMoney),
}
/// Compare the expected payout and bank receipts at the supplied banking-calendar age.
pub fn reconcile_bank(
    expected: WireMoney,
    received: WireMoney,
    banking_days: u32,
) -> Result<BankDecision, ProblemDetails> {
    let actual = received.minor_in(expected.currency).map_err(invalid)?;
    let delta = expected
        .minor
        .checked_sub(actual)
        .ok_or_else(|| invalid("bank delta overflow"))?;
    let balance = WireMoney::new(delta, expected.currency);
    Ok(match delta {
        0 => BankDecision::Matched,
        1.. if banking_days <= 5 => BankDecision::InTransit(balance),
        _ => BankDecision::Alert(balance),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::CurrencyCode;
    #[test]
    fn report_and_bank_deltas() {
        let amount = |n| WireMoney::new(n, CurrencyCode::RUB);
        let keys = ["a", "b", "c", "d", "e", "f", "a"];
        let minors = [
            61000000, 12200000, 24400000, 6100000, -18300000, -500000, 61000000,
        ];
        let lines = keys.into_iter().zip(minors.map(amount));
        let report = reconcile_report(amount(84900001), lines).expect("one currency");
        assert_eq!(report.calculated, amount(84900000));
        assert_eq!(report.delta, amount(1));
        assert!(!report.allows_posting());
        let bank =
            |age| reconcile_bank(report.calculated, amount(80000000), age).expect("valid payout");
        assert_eq!(bank(5), BankDecision::InTransit(amount(4900000)));
        assert_eq!(bank(6), BankDecision::Alert(amount(4900000)));
    }
}
