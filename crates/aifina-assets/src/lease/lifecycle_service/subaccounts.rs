//! Separate derecognition of surrendered rights from repricing retained rights.
use super::*;
use crate::commands::JournalEffect;

const GROSS: &str = "76.07.1";
const DISCOUNT: &str = "76.07.5";
const VAT: &str = "76.07.9";

pub(super) fn derecognize(
    effects: &mut Vec<JournalEffect>,
    rou: Money,
    liability: Money,
    accumulated: Money,
) -> Result<(), AssetError> {
    post(effects, DEPR, ROU, accumulated);
    post(
        effects,
        LIABILITY,
        ROU,
        Money::new(rou.minor.min(liability.minor), rou.currency)?,
    );
    post(effects, LIABILITY, "91.01", liability.checked_sub(rou)?);
    post(effects, "91.02", ROU, rou.checked_sub(liability)?);
    Ok(())
}

#[derive(serde::Serialize)]
pub(crate) struct DeferredBalance {
    kind: String,
    id: aifina_core::PrefixedUlid,
    difference: Money,
    tax: Money,
}

impl Lease {
    /// Standalone valuation at the requested rate, before month-close aggregation.
    pub(crate) fn deferred_balances(
        &self,
        rate: RationalRate,
    ) -> Result<Vec<DeferredBalance>, AssetError> {
        self.deferred_tax_pair(rate, [0, 0])
            .into_iter()
            .map(|leg| {
                let td = leg
                    .balance_nature
                    .signed_td(leg.carrying_bu_minor, leg.carrying_nu_minor)
                    .ok_or(MoneyError::Overflow)?;
                let difference = Money::new(td, self.balances.rou.currency)?;
                Ok(DeferredBalance {
                    kind: leg.object_kind,
                    id: leg.object_ulid,
                    difference,
                    tax: difference.apply_rate(rate, self.terms.rounding)?,
                })
            })
            .collect()
    }

    pub(crate) fn remeasure(
        &self,
        command: ModifyLease,
        share: Option<RationalRate>,
    ) -> Result<LeaseTransition, AssetError> {
        let Some(share) = share else {
            return self.modify(command);
        };
        self.check_boundary(command.change)?;
        if share.num() <= 0
            || share.num() >= share.den()
            || self.terms.mode == LeaseMode::ShortOrLowValue
        {
            return Err(AssetError::Invalid(
                "expected a partial surrender of capitalized rights",
            ));
        }
        let mut retained = self.clone();
        let remove = |amount: &mut Money| -> Result<Money, AssetError> {
            let part = amount.apply_rate(share, self.terms.rounding)?;
            let part = Money::new(part.minor.min(amount.minor), amount.currency)?;
            *amount = amount.checked_sub(part)?;
            Ok(part)
        };
        let mut effects = Vec::new();
        derecognize(
            &mut effects,
            remove(&mut retained.balances.rou)?,
            remove(&mut retained.balances.liability)?,
            remove(&mut retained.accumulated)?,
        )?;
        let mut next = retained.modify(command)?;
        effects.append(&mut next.effects.rsbu);
        next.effects.rsbu = effects;
        Ok(next)
    }

    fn deferrals(&self) -> Result<[Money; 2], AssetError> {
        let zero = Money::zero(self.balances.liability.currency);
        let mut discount = zero;
        let mut vat = zero;
        for row in &self.periods[self.closed..] {
            discount = discount.checked_add(row.interest)?;
            vat = vat.checked_add(row.payment.vat)?;
        }
        self.balances
            .liability
            .checked_add(discount)?
            .checked_add(vat)?;
        Ok([discount, vat])
    }
}

impl LeaseTransition {
    /// Preserve the supplier payable and tax register. Only the statutory
    /// liability is decomposed into gross, unearned interest and future VAT.
    pub(crate) fn allocate_liability(
        &mut self,
        old: Option<&Lease>,
        split: bool,
    ) -> Result<(), AssetError> {
        if old.is_none() {
            self.lease.split_liability =
                split && self.lease.terms.mode != LeaseMode::ShortOrLowValue;
        }
        if !self.lease.split_liability {
            return Ok(());
        }
        let effects = &mut self.effects.rsbu;
        let accrued = old.is_some_and(|prior| self.lease.closed > prior.closed);
        for effect in &mut *effects {
            if effect.debit == LIABILITY {
                effect.debit = GROSS;
            }
            if effect.credit == LIABILITY {
                effect.credit = if accrued { DISCOUNT } else { GROSS };
            }
            if accrued && effect.debit == "19" {
                effect.credit = VAT;
            }
        }
        if accrued {
            let vat = self.lease.periods[self.lease.closed - 1].payment.vat;
            post(effects, GROSS, "60", vat);
        } else {
            let zero = Money::zero(self.lease.balances.rou.currency);
            let before = old.map(Lease::deferrals).transpose()?.unwrap_or([zero; 2]);
            let after = self.lease.deferrals()?;
            for (i, code) in [DISCOUNT, VAT].into_iter().enumerate() {
                post(effects, code, GROSS, after[i].checked_sub(before[i])?);
                post(effects, GROSS, code, before[i].checked_sub(after[i])?);
            }
        }
        Ok(())
    }
}
