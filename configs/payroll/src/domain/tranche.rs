use super::{
    displacement::{attr, group, rounding},
    invalid,
};
use aifina_core::{
    Money, MoneyAllocation, PrefixedUlid, ProblemDetails, RationalRate, RoundingMode,
    apply_rational_rate, div_rounded,
};
use aifina_ports::ports::payroll::adjustment::{AdjustmentEffects, CatalogAttributes, Payment};
use std::collections::BTreeMap;

pub(crate) struct Limits<'a> {
    rounding: RoundingMode,
    balance_account: &'a str,
    authorities: &'a BTreeMap<String, String>,
    offset: RationalRate,
    aggregate: &'a BTreeMap<String, String>,
}

fn fraction(raw: &str) -> Result<RationalRate, ProblemDetails> {
    let bps: i64 = raw.parse().map_err(invalid)?;
    if !(0..=10_000).contains(&bps) {
        return Err(invalid("invalid withholding limit"));
    }
    RationalRate::new(bps, 10_000).map_err(invalid)
}

impl<'a> Limits<'a> {
    pub(crate) fn load(catalog: &'a CatalogAttributes) -> Result<Self, ProblemDetails> {
        let payment = group(catalog, "payroll_payment")?;
        let row = payment
            .get("tranche")
            .ok_or_else(|| invalid("missing payment rule"))?;
        if rounding(row, "offset_rounding")? != RoundingMode::Floor {
            return Err(invalid("offset ceiling must round down"));
        }
        Ok(Self {
            rounding: rounding(row, "rounding")?,
            balance_account: attr(row, "balance_account")?,
            authorities: payment
                .get("eligible_authorities")
                .filter(|r| !r.is_empty())
                .ok_or_else(|| invalid("missing authority rules"))?,
            offset: fraction(attr(row, "offset_bps")?)?,
            aggregate: payment
                .get("aggregate_bps")
                .filter(|r| !r.is_empty())
                .ok_or_else(|| invalid("missing collection limits"))?,
        })
    }
}

pub(crate) fn calculate(
    person: &PrefixedUlid,
    p: &Payment<'_>,
    limits: &Limits<'_>,
) -> Result<AdjustmentEffects, ProblemDetails> {
    let currency = p.actual.currency;
    let money = |v: i128| Money::new(i64::try_from(v).map_err(invalid)?, currency).map_err(invalid);
    let actual = p.actual.minor;
    let (issued, accrued) = p.paid_and_accrued;
    let (debt_id, balance) = p.debt;
    let (class, withheld) = p.withholding;
    if [
        actual,
        p.prior_paid_minor,
        issued,
        balance,
        withheld,
        p.prior_offset_minor,
    ]
    .into_iter()
    .any(|v| v < 0)
        || withheld > actual
        || p.prior_offset_minor > withheld
    {
        return Err(invalid("invalid payment or prior deductions"));
    }
    let aggregate = fraction(attr(limits.aggregate, class)?)?;
    let mut groups = BTreeMap::<&str, i128>::new();
    for (key, row) in p.bases {
        if row.currency != currency || key.is_empty() {
            return Err(invalid("invalid group or currency"));
        }
        let sum = groups.entry(key).or_default();
        *sum = sum
            .checked_add(i128::from(row.minor))
            .ok_or_else(|| invalid("tax group overflow"))?;
    }
    let mut cash_bases = BTreeMap::new();
    let mut carry = BTreeMap::new();
    let mut weights = Vec::new();
    for (&key, &base) in &groups {
        carry.insert(format!("pit.carry_neg::{key}"), money(base.min(0))?);
        cash_bases.insert(key.to_owned(), Money::zero(currency));
        if base > 0 {
            weights.push((key, base));
        }
    }
    if p.planned_minor > 0 && !weights.is_empty() {
        let total = weights.iter().try_fold(0i128, |v, (_, w)| {
            v.checked_add(*w)
                .ok_or_else(|| invalid("tax base overflow"))
        })?;
        let plan = i128::from(p.planned_minor);
        let target = |paid: i128| {
            div_rounded(
                total
                    .checked_mul(paid.min(plan))
                    .ok_or_else(|| invalid("payment target overflow"))?,
                plan,
                limits.rounding,
            )
            .map_err(invalid)
        };
        let previous = i128::from(p.prior_paid_minor);
        let increment = target(previous + i128::from(actual))? - target(previous)?;
        cash_bases
            .extend(MoneyAllocation::allocate_keyed(money(increment)?, &weights).map_err(invalid)?);
    }
    let debt = money((i128::from(issued) - i128::from(accrued.max(0))).max(0))?;
    let capacity = |rate, used: i64| -> Result<i64, ProblemDetails> {
        Ok(
            (apply_rational_rate(actual, rate, RoundingMode::Floor).map_err(invalid)? - used)
                .max(0),
        )
    };
    let mut offset = 0;
    if let Some(grounds) = p.authority
        && limits
            .authorities
            .get(&grounds.kind)
            .is_some_and(|v| v == "true")
        && &grounds.subject.0 == person
        && &grounds.subject.1 == debt_id
        && grounds.dates.contains(&p.date)
    {
        if grounds.remaining.currency != currency || grounds.remaining.minor < 0 {
            return Err(invalid("invalid consent balance"));
        }
        offset = debt
            .minor
            .min(grounds.remaining.minor)
            .min(actual - withheld)
            .min(capacity(limits.offset, p.prior_offset_minor)?)
            .min(capacity(aggregate, withheld)?);
    }
    let remaining = i128::from(debt.minor - offset);
    Ok(AdjustmentEffects::Tranche {
        cash_bases,
        carry,
        net: money(i128::from(actual - withheld - offset))?,
        offset: money(i128::from(offset))?,
        balance: (
            limits.balance_account.into(),
            money(remaining)?,
            money(remaining - i128::from(balance))?,
        ),
    })
}
