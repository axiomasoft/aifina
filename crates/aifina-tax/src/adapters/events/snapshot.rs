use std::collections::BTreeMap;

use aifina_core::{Money, ProblemDetails, RoundingMode, TaxId};
use serde::{Deserialize, Serialize, de::IgnoredAny};

use crate::{adapters::storage::failure, domain::quote::Basis};

#[derive(Serialize, Deserialize)]
pub(super) struct DocumentSnapshot<I, D, R, Q>(
    pub(super) I,
    pub(super) D,
    pub(super) R,
    pub(super) Q,
);

/// Signed calculation terms required to report or allocate an already committed amount.
#[derive(Deserialize)]
pub struct CommittedRuleTerms {
    /// Rule natural key.
    pub rule_code: String,
    /// Signed numerator.
    pub rate_num: i64,
    /// Positive denominator.
    pub rate_den: i64,
    /// Original signed rounding policy.
    pub rounding_mode: RoundingMode,
}

/// Exact input and reporting amounts allocated to a single filing tag.
#[derive(Deserialize)]
pub struct CommittedLegAmounts {
    /// Rule version that allocated this tag.
    pub rule_id: TaxId,
    /// Allocated document basis.
    pub base: Money,
    /// Allocated document tax.
    pub tax: Money,
    /// Allocated tax in reporting currency.
    pub reporting_tax: Money,
}

/// Monetary projection of a persisted document quote, including events with no tax legs.
#[derive(Deserialize)]
pub struct CommittedQuoteAmounts {
    /// Document and functional valuations at commit time.
    pub basis: Basis,
    /// Posted allocations in both currencies.
    pub legs: Vec<CommittedLegAmounts>,
}

/// Read committed terms and amounts without applying the current pack schema to historic evidence.
pub fn read_committed_quote(
    snapshot: &str,
) -> Result<(BTreeMap<TaxId, CommittedRuleTerms>, CommittedQuoteAmounts), ProblemDetails> {
    let DocumentSnapshot(_, _, rules, quote) =
        serde_json::from_str::<DocumentSnapshot<IgnoredAny, IgnoredAny, _, _>>(snapshot)
            .map_err(failure)?;
    Ok((rules, quote))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::CurrencyCode;
    use serde_json::json;

    #[test]
    fn reads_valuations_committed_before_ledger_classification() -> Result<(), ProblemDetails> {
        let id = TaxId::generate();
        let usd = |minor| Money {
            currency: CurrencyCode::USD,
            minor,
        };
        let eur = |minor| Money {
            currency: CurrencyCode::EUR,
            minor,
        };
        let snapshot = json!([{}, {}, {
            id.as_str(): {"rule_code":"standard", "rate_num":3, "rate_den":7,
                "rounding_mode":"HALF_UP", "condition_cel":"true"}
        }, {
            "basis":{"amount":usd(28),"reporting_amount":eur(259),"exponent":2,"reporting_exponent":2},
            "legs":[{"rule_id":id,"tag":"output","base":usd(28),"tax":usd(12),"reporting_tax":eur(111)}]
        }]);
        let (terms, quote) = read_committed_quote(&snapshot.to_string())?;
        assert_eq!(terms[&id].rounding_mode, RoundingMode::HalfUp);
        assert_eq!(quote.legs[0].reporting_tax, eur(111));
        Ok(())
    }
}
