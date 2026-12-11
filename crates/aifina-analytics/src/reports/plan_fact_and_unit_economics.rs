//! Plan/fact variance for income and cash budgets and unit contribution economics.
use aifina_core::{Money, MoneyError, RationalRate, RoundingMode, apply_rational_rate};

/// Variance in the budget line's currency and relative to absolute plan.
pub struct PlanFact {
    /// Actual less plan.
    pub variance: Money,
    /// Signed basis points. A zero plan has no relative variance.
    pub variance_bps: Option<i64>,
}

/// Compare like-currency BDR or BDDS measures after grouping by budget line.
pub fn plan_fact(plan: Money, actual: Money) -> Result<PlanFact, MoneyError> {
    let variance = actual.checked_sub(plan)?;
    let variance_bps = if plan.minor == 0 {
        None
    } else {
        Some(apply_rational_rate(
            variance.minor,
            RationalRate::new(
                10_000,
                plan.minor.checked_abs().ok_or(MoneyError::Overflow)?,
            )?,
            RoundingMode::HalfUp,
        )?)
    };
    Ok(PlanFact {
        variance,
        variance_bps,
    })
}

/// Per-unit results, rounded once from group totals.
pub struct UnitEconomics {
    /// Revenue per sold unit.
    pub revenue: Money,
    /// Variable cost per unit.
    pub variable_cost: Money,
    /// Contribution per unit, derived from unrounded total contribution.
    pub contribution: Money,
}

/// Calculate per-unit economics for a positive number of whole units.
pub fn unit_economics(
    revenue: Money,
    variable_cost: Money,
    units: i64,
) -> Result<UnitEconomics, MoneyError> {
    let contribution = revenue.checked_sub(variable_cost)?;
    let rate = RationalRate::new(1, units)?;
    let per_unit = |m: Money| {
        Money::new(
            apply_rational_rate(m.minor, rate, RoundingMode::HalfUp)?,
            m.currency,
        )
    };
    Ok(UnitEconomics {
        revenue: per_unit(revenue)?,
        variable_cost: per_unit(variable_cost)?,
        contribution: per_unit(contribution)?,
    })
}
