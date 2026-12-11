//! Period expense is the difference of two rounded cumulative targets.
use crate::model::AssetKey;
use crate::model::{AssetDepreciationEntry, AssetError, AssetRevision, DepreciationMethod};
use aifina_core::{BusinessDate, Money, MoneyError, QtyScaled11, RoundingMode, div_rounded};
use std::collections::BTreeMap;

/// Cumulative physical production from this version's start through two consecutive closes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Production {
    /// Output through the preceding period.
    pub before: i128,
    /// Output through the requested period.
    pub after: i128,
}

pub(crate) fn share(total: Money, elapsed: i128, denominator: i128) -> Result<Money, AssetError> {
    let n = i128::from(total.minor)
        .checked_mul(elapsed)
        .ok_or(MoneyError::Overflow)?;
    let minor = div_rounded(n, denominator, RoundingMode::HalfUp)?;
    Ok(Money::new(
        i64::try_from(minor).map_err(|_| MoneyError::Overflow)?,
        total.currency,
    )?)
}

fn month_number(date: BusinessDate) -> i32 {
    let d = date.inner();
    i32::from(d.year()) * 12 + i32::from(d.month())
}

impl AssetRevision {
    /// Validate a reconstructed or newly commissioned schedule before persistence.
    pub fn validate(&self) -> Result<(), AssetError> {
        if !self.valid.is_valid() || self.estimate.months == 0 || self.tax.months == 0 {
            return Err(AssetError::Invalid("invalid interval or useful life"));
        }
        let currency = self.opening.currency;
        for amount in [self.opening, self.estimate.salvage, self.tax.basis] {
            Money::zero(currency).checked_add(amount)?;
            if amount.minor < 0 {
                return Err(AssetError::Invalid("negative basis or salvage"));
            }
        }
        if matches!(self.estimate.method, DepreciationMethod::UnitsOfProd(QtyScaled11(n)) if n <= 0)
        {
            return Err(AssetError::Invalid("expected production must be positive"));
        }
        Ok(())
    }

    /// Remaining BU and NU amounts after all periods preceding the given calendar month.
    pub(crate) fn balances_before(
        &self,
        month: BusinessDate,
        output: i128,
    ) -> Result<(Money, Money), AssetError> {
        let n = i128::from(self.estimate.months);
        let k = i128::from(month_number(month) - month_number(self.valid.valid_from)).clamp(0, n);
        let (weight, total) = match self.estimate.method {
            DepreciationMethod::Linear => (k, n),
            DepreciationMethod::Diminishing => (k * (2 * n - k + 1), n * (n + 1)),
            DepreciationMethod::UnitsOfProd(total) => {
                if output < 0 || (k == 0 && output != 0) {
                    return Err(AssetError::Invalid(
                        "invalid cumulative output before period",
                    ));
                }
                (output.min(total.raw()), total.raw())
            }
        };
        // A salvage estimate at or above carrying amount suspends BU charges.
        let basis = Money::new(
            (self.opening.minor - self.estimate.salvage.minor).max(0),
            self.opening.currency,
        )?;
        let bu = self.opening.checked_sub(share(basis, weight, total)?)?;
        let life = i128::from(self.tax.months);
        let elapsed = i128::from(month_number(month) - month_number(self.tax.start)).clamp(0, life);
        let nu = self
            .tax
            .basis
            .checked_sub(share(self.tax.basis, elapsed, life)?)?;
        Ok((bu, nu))
    }
}

/// Calculate one close using the version in force on the last day of the month.
pub fn depreciate(
    revision: &AssetRevision,
    period_end: BusinessDate,
    output: Production,
) -> Result<AssetDepreciationEntry, AssetError> {
    revision.validate()?;
    if period_end < revision.valid.valid_from
        || revision.valid.valid_to.is_some_and(|end| period_end >= end)
    {
        return Err(AssetError::OutsideRevision);
    }
    let next = period_end.checked_add_days(1)?;
    if next.inner().day() != 1 || output.before < 0 || output.after < output.before {
        return Err(AssetError::Invalid(
            "expected month end and nondecreasing production",
        ));
    }
    let (book, tax) = revision.balances_before(period_end, output.before)?;
    let (closing_nbv, closing_nu) = revision.balances_before(next, output.after)?;
    Ok(AssetDepreciationEntry {
        key: revision.key.clone(),
        class: revision.class,
        period_end,
        bu: book.checked_sub(closing_nbv)?,
        nu: tax.checked_sub(closing_nu)?,
        closing_nbv,
        closing_nu,
    })
}

/// Monthly nonlinear NU group charge, applied once to the whole pool balance.
pub fn nonlinear_pool_charge(opening: Money, monthly_rate_bps: u16) -> Result<Money, AssetError> {
    if opening.minor < 0 || !(1..=10_000).contains(&monthly_rate_bps) {
        return Err(AssetError::Invalid(
            "invalid nonlinear pool balance or rate",
        ));
    }
    share(opening, i128::from(monthly_rate_bps), 10_000)
}

/// Allocate a single group charge to its members in proportion to their opening tax balances.
/// Equal remainders are settled in stable asset-ID order.
pub fn allocate_nonlinear_pool(
    members: &BTreeMap<AssetKey, Money>,
    monthly_rate_bps: u16,
) -> Result<BTreeMap<String, Money>, AssetError> {
    let (first_key, first) = members
        .first_key_value()
        .ok_or(AssetError::Invalid("empty nonlinear pool"))?;
    let mut total = Money::zero(first.currency);
    let mut weights = Vec::with_capacity(members.len());
    for (asset, balance) in members {
        if asset.org_id != first_key.org_id || balance.minor < 0 {
            return Err(AssetError::Invalid(
                "unowned member or negative pool balance",
            ));
        }
        total = total.checked_add(*balance)?;
        weights.push((asset.asset_id.as_str(), i128::from(balance.minor)));
    }
    let charge = nonlinear_pool_charge(total, monthly_rate_bps)?;
    if charge.minor == 0 {
        return Ok(members
            .keys()
            .map(|key| (key.asset_id.as_str().to_owned(), charge))
            .collect());
    }
    aifina_core::MoneyAllocation::allocate_keyed(charge, &weights)
        .map_err(|_| AssetError::Invalid("invalid tax pool allocation"))
}
