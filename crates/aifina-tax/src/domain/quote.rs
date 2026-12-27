//! Reproducible quote over the effective rule slice and posted document bases.
use super::{
    calculator::calculate,
    cel::{Aggregates, Predicate},
    entry_kind::EntryKind,
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, MoneyAllocation, ProblemDetails, RationalRate, RoundingMode,
    TaxId, jcs_sha256_hex,
};
use cel::{Interrupt, Value as CelValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Data-owned rate and repartition, preserved verbatim in the rule snapshot.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Stable natural key used for temporal selection.
    pub rule_code: String,
    /// Inclusive beginning of the validity interval.
    pub valid_from: BusinessDate,
    /// Exclusive end of the validity interval.
    pub valid_to: Option<BusinessDate>,
    /// Signed numerator.
    pub rate_num: i64,
    /// Strictly positive denominator.
    pub rate_den: i64,
    /// Mandatory rounding policy from the signed rule.
    pub rounding_mode: RoundingMode,
    /// Predicate over the document and server-supplied facts.
    pub condition_cel: String,
    /// Minimum absolute tax in the document currency.
    pub minimum: Option<Money>,
    /// Maximum absolute tax in the document currency.
    pub maximum: Option<Money>,
    /// Repartition weights keyed by filing tag.
    pub repartition: BTreeMap<String, i64>,
    /// Reference into the active chart of accounts.
    pub gl_role: String,
    /// Ledger classification supplied by the signed rule.
    pub entry_kind: EntryKind,
    /// Binding to the rule's source of law.
    pub legal_source_ref: String,
}
/// Posted amount and functional valuation, both supplied by the store.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Basis {
    /// Taxable base in the document currency.
    pub amount: Money,
    /// Base using the effective conversion pinned at posting.
    pub reporting_amount: Money,
    /// Minor-unit exponent for the input currency.
    pub exponent: u8,
    /// Minor-unit exponent for the filing currency.
    pub reporting_exponent: u8,
}
/// One allocated filing tag and its provenance.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Leg {
    /// Immutable rule ID.
    pub rule_id: TaxId,
    /// Tag from the signed repartition.
    pub tag: String,
    /// GL role resolved by the store before committing.
    pub gl_role: String,
    /// Classification from the pinned rule.
    pub entry_kind: EntryKind,
    /// Allocated document basis.
    pub base: Money,
    /// Allocated functional basis.
    pub reporting_base: Money,
    /// Signed document amount.
    pub tax: Money,
    /// Signed reporting amount.
    pub reporting_tax: Money,
}
/// Signed amounts, tags and hashes for one calculation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Quote {
    /// Input basis.
    pub basis: Basis,
    /// Exact rules and versions selected by the store.
    pub rule_snapshot_hash: String,
    /// One row per matched rule and tag.
    pub legs: Vec<Leg>,
}
pub(crate) fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_rule", e.to_string()).with_status(422)
}
impl Rule {
    /// Validate the stored rate, intervals, bounds and static predicate at staging time.
    pub fn validate(&self) -> Result<Predicate, ProblemDetails> {
        RationalRate::new(self.rate_num, self.rate_den).map_err(invalid)?;
        if self.rule_code.is_empty()
            || self.legal_source_ref.is_empty()
            || self.gl_role.is_empty()
            || self.valid_to.is_some_and(|d| d <= self.valid_from)
            || self.repartition.is_empty()
            || self.repartition.values().any(|w| *w < 0)
            || !self.repartition.values().any(|w| *w > 0)
            || self
                .minimum
                .iter()
                .chain(&self.maximum)
                .any(|m| m.minor < 0)
            || matches!((self.minimum,self.maximum),(Some(a),Some(b)) if a.currency!=b.currency || a.minor>b.minor)
        {
            return Err(invalid(
                "invalid tax rule interval, repartition or monetary bounds",
            ));
        }
        Predicate::compile(&self.condition_cel).map_err(super::cel::RuleError::problem)
    }
    fn tax(
        &self,
        base: Money,
        exp: u8,
        source: Money,
        convert_bound: impl Fn(Money) -> Result<Money, ProblemDetails>,
    ) -> Result<Money, ProblemDetails> {
        let tax = calculate(
            base,
            RationalRate::new(self.rate_num, self.rate_den).map_err(invalid)?,
            self.rounding_mode,
            exp,
        )
        .map_err(invalid)?;
        for bound in self.minimum.iter().chain(&self.maximum) {
            if bound.currency != source.currency {
                return Err(invalid("bound currency mismatch"));
            }
        }
        if source.minor == 0 {
            return Ok(Money::zero(base.currency));
        }
        let floor = self
            .minimum
            .map(&convert_bound)
            .transpose()?
            .map_or(0, |m| m.minor);
        let cap = self
            .maximum
            .map(convert_bound)
            .transpose()?
            .map_or(i64::MAX, |m| m.minor);
        // A fixed minimum follows the source charge or credit, including when its rate is zero.
        let direction = if self.rate_num < 0 {
            -source.minor.signum()
        } else {
            source.minor.signum()
        };
        Money::new(tax.minor.abs().clamp(floor, cap) * direction, base.currency).map_err(invalid)
    }
}

/// Compute a quote using server-selected rule IDs. Stable ordering fixes the hash and Hamilton ties.
pub fn quote<I: Interrupt>(
    basis: Basis,
    date: BusinessDate,
    rules: &BTreeMap<TaxId, Rule>,
    facts: &BTreeMap<String, CelValue>,
    deadline: impl Fn() -> I,
) -> Result<Quote, ProblemDetails> {
    let amount = basis.amount;
    quote_lines(basis, date, rules, &[(amount, facts.clone())], deadline)
}

/// Evaluate eligibility on each source line and round once per rule over its matched basis.
pub fn quote_lines<I: Interrupt>(
    basis: Basis,
    date: BusinessDate,
    rules: &BTreeMap<TaxId, Rule>,
    lines: &[(Money, BTreeMap<String, CelValue>)],
    deadline: impl Fn() -> I,
) -> Result<Quote, ProblemDetails> {
    if total(basis.amount.currency, lines.iter().map(|(value, _)| *value))? != basis.amount {
        return Err(invalid("line amounts differ from document basis"));
    }
    if basis.reporting_amount.minor != 0
        && basis.reporting_amount.minor.signum() != basis.amount.minor.signum()
    {
        return Err(invalid("inconsistent posted valuation"));
    }
    let convert = |m: Money| -> Result<Money, ProblemDetails> {
        if m.currency != basis.amount.currency {
            return Err(invalid("bound currency mismatch"));
        }
        if m.currency == basis.reporting_amount.currency {
            if basis.amount != basis.reporting_amount {
                return Err(invalid("inconsistent posted valuation"));
            }
            return Ok(m);
        }
        if m == basis.amount {
            return Ok(basis.reporting_amount);
        }
        let den = i128::from(basis.amount.minor);
        let num = i128::from(m.minor) * i128::from(basis.reporting_amount.minor);
        let minor = aifina_core::div_rounded(num * den.signum(), den.abs(), RoundingMode::HalfEven)
            .map_err(invalid)?;
        Money::new(
            i64::try_from(minor).map_err(invalid)?,
            basis.reporting_amount.currency,
        )
        .map_err(invalid)
    };
    let mut legs = Vec::new();
    if rules.is_empty() {
        return Err(invalid("no effective rule"));
    }
    for (id, rule) in rules {
        if date < rule.valid_from || rule.valid_to.is_some_and(|d| date >= d) {
            return Err(invalid("rule outside valid interval"));
        }
        let p = rule.validate()?;
        let mut matched = None;
        let aggregates = Arc::new(Aggregates::default());
        for (value, facts) in lines {
            if p.evaluate(facts, aggregates.clone(), basis.exponent, &deadline)
                .map_err(super::cel::RuleError::problem)?
            {
                matched = Some(
                    matched
                        .unwrap_or(Money::zero(basis.amount.currency))
                        .checked_add(*value)
                        .map_err(invalid)?,
                );
            }
        }
        let Some(matched) = matched else { continue };
        let functional = convert(matched)?;
        let amount = rule.tax(matched, basis.exponent, matched, Ok)?;
        let report = rule.tax(functional, basis.reporting_exponent, matched, convert)?;
        let weights = rule
            .repartition
            .iter()
            .map(|(k, w)| (k.as_str(), i128::from(*w)))
            .collect::<Vec<_>>();
        let bases = MoneyAllocation::allocate_keyed(matched, &weights).map_err(invalid)?;
        let reporting_bases =
            MoneyAllocation::allocate_keyed(functional, &weights).map_err(invalid)?;
        let reporting = MoneyAllocation::allocate_keyed(report, &weights).map_err(invalid)?;
        for (tag, tax) in MoneyAllocation::allocate_keyed(amount, &weights).map_err(invalid)? {
            legs.push(Leg {
                base: *bases.get(&tag).ok_or_else(|| invalid("missing base tag"))?,
                reporting_base: *reporting_bases
                    .get(&tag)
                    .ok_or_else(|| invalid("missing reporting base tag"))?,
                rule_id: id.clone(),
                reporting_tax: *reporting
                    .get(&tag)
                    .ok_or_else(|| invalid("missing allocated tag"))?,
                tag,
                gl_role: rule.gl_role.clone(),
                entry_kind: rule.entry_kind,
                tax,
            });
        }
    }
    Ok(Quote {
        basis,
        rule_snapshot_hash: rule_hash(rules.values())?,
        legs,
    })
}

/// Hash effective signed rule content independently of local database identifiers.
pub fn rule_hash<'a>(rules: impl IntoIterator<Item = &'a Rule>) -> Result<String, ProblemDetails> {
    let mut sorted = BTreeMap::new();
    for rule in rules {
        if sorted
            .insert((&rule.rule_code, rule.valid_from), rule)
            .is_some()
        {
            return Err(invalid("duplicate effective rule"));
        }
    }
    jcs_sha256_hex(&sorted.into_values().collect::<Vec<_>>()).map_err(invalid)
}

/// Checked aggregate total in the caller's expected currency.
pub fn total(
    currency: CurrencyCode,
    amounts: impl IntoIterator<Item = Money>,
) -> Result<Money, ProblemDetails> {
    amounts
        .into_iter()
        .try_fold(Money::zero(currency), |sum, m| sum.checked_add(m))
        .map_err(invalid)
}

/// Auditable breakdown of one rounded tax amount distributed deterministically by key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundingAllocationTrace {
    /// Exact rational rate `(num, den)`.
    pub rate_num: i64,
    /// Strictly positive rational denominator.
    pub rate_den: i64,
    /// Explicit rounding policy used (no hidden default).
    pub rounding_mode: RoundingMode,
    /// Scale/exponent of the transaction currency.
    pub exponent: u8,
    /// Scale/exponent of the reporting currency.
    pub reporting_exponent: u8,
    /// Document-currency taxable base.
    pub base: Money,
    /// Reporting-currency taxable base.
    pub reporting_base: Money,
    /// Document-currency rounded tax total.
    pub total_tax: Money,
    /// Reporting-currency rounded tax total.
    pub total_reporting_tax: Money,
    /// Exact deterministic key-ordered allocation of `total_tax`.
    pub shares: BTreeMap<String, Money>,
    /// Remainder distributed across the ordered keys (`total_tax - sum(floor_shares)`).
    pub remainder: Money,
}

/// Computes an auditable allocation trace over a single rule using `MoneyAllocation::allocate_keyed`.
pub fn trace_allocation(
    basis: Basis,
    rule: &Rule,
    keys: &[&str],
) -> Result<RoundingAllocationTrace, ProblemDetails> {
    let _ = rule.validate()?;
    if keys.is_empty() {
        return Err(invalid("allocation keys must not be empty"));
    }
    let total_tax = rule.tax(basis.amount, basis.exponent, basis.amount, Ok)?;
    let total_reporting_tax = rule.tax(
        basis.reporting_amount,
        basis.reporting_exponent,
        basis.amount,
        |_| Ok(basis.reporting_amount),
    )?;
    let weights: Vec<(&str, i128)> = keys.iter().map(|k| (*k, 1_i128)).collect();
    let shares = MoneyAllocation::allocate_keyed(total_tax, &weights).map_err(invalid)?;
    let n = i64::try_from(keys.len()).map_err(invalid)?;
    let floor_each = total_tax.minor.div_euclid(n);
    let floor_sum = Money::new(
        floor_each
            .checked_mul(n)
            .ok_or_else(|| invalid("overflow"))?,
        total_tax.currency,
    )
    .map_err(invalid)?;
    let remainder = total_tax.checked_sub(floor_sum).map_err(invalid)?;
    Ok(RoundingAllocationTrace {
        rate_num: rule.rate_num,
        rate_den: rule.rate_den,
        rounding_mode: rule.rounding_mode,
        exponent: basis.exponent,
        reporting_exponent: basis.reporting_exponent,
        base: basis.amount,
        reporting_base: basis.reporting_amount,
        total_tax,
        total_reporting_tax,
        shares,
        remainder,
    })
}
