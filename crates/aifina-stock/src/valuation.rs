use super::*;
use aifina_core::{MoneyAllocation, RoundingMode, div_rounded};
use std::collections::BTreeMap;

impl Balance {
    pub(crate) fn zero(currency: CurrencyCode) -> Self {
        Self {
            qty: QtyMicro(0),
            cost: Money::zero(currency),
            reserve: Money::zero(currency),
        }
    }

    pub(crate) fn add(self, rhs: Self) -> Result<Self, StockError> {
        if rhs.qty.0 < 0
            || rhs.cost.minor < 0
            || rhs.reserve.minor < 0
            || (rhs.qty.0 == 0 && (rhs.cost.minor != 0 || rhs.reserve.minor != 0))
        {
            return Err(StockError::Invalid("invalid layer balance"));
        }
        Ok(Self {
            qty: QtyMicro(
                self.qty
                    .0
                    .checked_add(rhs.qty.0)
                    .ok_or(MoneyError::Overflow)?,
            ),
            cost: self.cost.checked_add(rhs.cost)?,
            reserve: self.reserve.checked_add(rhs.reserve)?,
        })
    }
}

pub(crate) fn prorate(amount: Money, take: i64, available: i64) -> Result<Money, StockError> {
    if take == available {
        return Ok(amount);
    }
    let numerator = i128::from(amount.minor)
        .checked_mul(i128::from(take))
        .ok_or(MoneyError::Overflow)?;
    let minor = div_rounded(numerator, i128::from(available), RoundingMode::HalfUp)?;
    Ok(Money::new(
        i64::try_from(minor).map_err(|_| MoneyError::Overflow)?,
        amount.currency,
    )?)
}

fn allocate<'a>(
    amount: Money,
    weights: impl Iterator<Item = (&'a StockId, i64)>,
) -> Result<BTreeMap<String, Money>, StockError> {
    let buckets: Vec<_> = weights
        .filter(|(_, qty)| *qty > 0)
        .map(|(id, qty)| (id.as_str(), i128::from(qty)))
        .collect();
    if buckets.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(MoneyAllocation::allocate_keyed(amount, &buckets)?)
}

pub(crate) fn consume<K>(
    mut lots: Vec<Lot<K>>,
    total: Balance,
    take: QtyMicro,
    method: Method,
    plan: &mut PostingPlan<K>,
) -> Result<(), StockError> {
    if take.0 <= 0 {
        return Err(StockError::Invalid("take must be positive"));
    }
    if take > total.qty {
        return Err(StockError::Insufficient);
    }
    lots.sort_by_key(|lot| (lot.origin.date, lot.seq));
    let mut needed = take.0;
    let takes: Vec<_> = lots
        .iter()
        .map(|lot| {
            let qty = needed.min(lot.balance.qty.0);
            needed -= qty;
            qty
        })
        .collect();
    let avco = if method == Method::Avco {
        let out = prorate(total.cost, take.0, total.qty.0)?;
        let layers = lots.iter().zip(&takes);
        let consumed = layers.clone().map(|(lot, &qty)| (&lot.id, qty));
        let surviving = layers.map(|(lot, &qty)| (&lot.id, lot.balance.qty.0 - qty));
        Some((
            allocate(out, consumed)?,
            allocate(total.cost.checked_sub(out)?, surviving)?,
        ))
    } else {
        None
    };
    for (mut lot, qty) in lots.into_iter().zip(takes) {
        let old = lot.balance;
        let zero = Money::zero(old.cost.currency);
        let consumed_cost = match &avco {
            Some((consumed, _)) => consumed.get(lot.id.as_str()).copied().unwrap_or(zero),
            None => prorate(old.cost, qty, old.qty.0)?,
        };
        let reserve = prorate(old.reserve, qty, old.qty.0)?;
        let book_cost = old.cost.checked_sub(consumed_cost)?;
        let cost = match &avco {
            Some((_, surviving)) => surviving.get(lot.id.as_str()).copied().unwrap_or(zero),
            None => book_cost,
        };
        if cost != book_cost {
            plan.adjustments.push(CostAdjustment {
                lot: lot.id.clone(),
                delta: cost.checked_sub(book_cost)?,
            });
        }
        if qty > 0 {
            plan.consumptions.push(Consumption {
                lot: lot.id.clone(),
                released: Balance {
                    qty: QtyMicro(qty),
                    cost: consumed_cost,
                    reserve,
                },
            });
        }
        lot.balance = Balance {
            qty: QtyMicro(old.qty.0 - qty),
            cost,
            reserve: old.reserve.checked_sub(reserve)?,
        };
        if lot.balance != old {
            plan.updated.push(lot);
        }
    }
    Ok(())
}
