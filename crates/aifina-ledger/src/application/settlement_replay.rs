//! Prior principal intervals on each obligation whose registered VAT is affected by a rewind.

use std::collections::{BTreeMap, VecDeque};

use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails};

use crate::domain::settlement::{OpenItem, SettlementBatchWithLegs, invalid_settlement};

/// A rewind may replay an entirely unregistered contract. Only previously booked intervals carry a basis.
#[derive(Default)]
pub(super) struct SettlementReplay {
    pub(super) rewound: bool,
    by_obligation: BTreeMap<PrefixedUlid, VecDeque<(i64, Option<PrefixedUlid>)>>,
}

pub(super) struct PriorAllocation {
    obligation: PrefixedUlid,
    advance_date: BusinessDate,
    advance: PrefixedUlid,
    batch: PrefixedUlid,
    principal: i64,
    booked: bool,
}

impl PriorAllocation {
    pub(super) fn from_batch(
        batch: &SettlementBatchWithLegs,
        items: &BTreeMap<PrefixedUlid, &OpenItem>,
        booked: bool,
    ) -> Result<Option<Self>, ProblemDetails> {
        let mut advances = batch.legs.iter().filter_map(|l| {
            items
                .get(&l.open_item_id)
                .filter(|i| i.item_kind.is_advance())
                .map(|i| (l, *i))
        });
        let mut obligations = batch.legs.iter().filter_map(|l| {
            items
                .get(&l.open_item_id)
                .filter(|i| i.item_kind.is_obligation())
                .map(|i| (l, *i))
        });
        let (Some((leg, advance)), Some((debt, obligation))) =
            (advances.next(), obligations.next())
        else {
            return Ok(None);
        };
        if advances.next().is_some()
            || obligations.next().is_some()
            || leg.delta_amount != debt.delta_amount
        {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_allocation",
                "a rewind requires a paired clearing of the same principal",
            ));
        }
        let principal = leg
            .delta_amount
            .minor
            .checked_neg()
            .filter(|n| *n > 0)
            .ok_or_else(|| {
                invalid_settlement("aifina.ledger.invalid_amount", "invalid rewind principal")
            })?;
        Ok(Some(Self {
            obligation: obligation.id.clone(),
            advance_date: advance.economic_date,
            advance: advance.id.clone(),
            batch: batch.batch.id.clone(),
            principal,
            booked,
        }))
    }
}

impl SettlementReplay {
    pub(super) fn from_allocations(mut old: Vec<PriorAllocation>) -> Self {
        old.sort_by(|a, b| {
            (&a.obligation, a.advance_date, &a.advance, &a.batch).cmp(&(
                &b.obligation,
                b.advance_date,
                &b.advance,
                &b.batch,
            ))
        });
        let mut result = Self {
            rewound: true,
            ..Self::default()
        };
        for leg in old {
            result
                .by_obligation
                .entry(leg.obligation)
                .or_default()
                .push_back((leg.principal, leg.booked.then_some(leg.batch)));
        }
        result
            .by_obligation
            .retain(|_, slices| slices.iter().any(|(_, basis)| basis.is_some()));
        result
    }

    /// Splits at every original booking boundary, including the end of the last booked amount.
    pub(super) fn take(
        &mut self,
        obligation: &PrefixedUlid,
        offered: i64,
    ) -> (i64, Option<PrefixedUlid>) {
        let Some(slices) = self.by_obligation.get_mut(obligation) else {
            return (offered, None);
        };
        let Some((remaining, basis)) = slices.front_mut() else {
            return (offered, None);
        };
        let amount = offered.min(*remaining);
        let source = basis.clone();
        *remaining -= amount;
        if *remaining == 0 {
            slices.pop_front();
        }
        (amount, source)
    }

    /// Direct payment extinguishes this principal without a replacement advance VAT deduction.
    pub(super) fn consume_direct(&mut self, obligation: &PrefixedUlid, mut amount: i64) {
        while amount > 0 {
            amount -= self.take(obligation, amount).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_preserves_earlier_booked_and_unbooked_principal_on_its_own_obligation()
    -> Result<(), Box<dyn std::error::Error>> {
        let obligation = PrefixedUlid::generate("oit")?;
        let other = PrefixedUlid::generate("oit")?;
        let slot = |day, principal, booked| -> Result<_, Box<dyn std::error::Error>> {
            Ok(PriorAllocation {
                obligation: obligation.clone(),
                advance_date: BusinessDate::parse(day)?,
                advance: PrefixedUlid::generate("oit")?,
                batch: PrefixedUlid::generate("sbt")?,
                principal,
                booked,
            })
        };
        let first = slot("2026-04-01", 60, true)?;
        let last = slot("2026-04-03", 10, true)?;
        let (first_basis, last_basis) = (first.batch.clone(), last.batch.clone());
        let mut replay =
            SettlementReplay::from_allocations(vec![last, slot("2026-04-02", 30, false)?, first]);
        assert_eq!(replay.take(&other, 95), (95, None));
        assert_eq!(replay.take(&obligation, 55), (55, Some(first_basis)));
        replay.consume_direct(&obligation, 20);
        assert_eq!(replay.take(&obligation, 42), (15, None));
        assert_eq!(replay.take(&obligation, 27), (10, Some(last_basis)));
        assert_eq!(replay.take(&obligation, 17), (17, None));
        Ok(())
    }
}
