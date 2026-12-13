//! L04 NoTemporalUpdate. Supersede the old row and append the returned effective slices.
use crate::{
    capex_and_commissioning::{CapitalCostSource, CipCostItem},
    commands::{EffectiveChange, JournalEffect, ReviseAsset, TaxDestination, Valuation, post},
    model::{
        AssetClass, AssetDisposedEvent, AssetError, AssetRevision, BookEstimate, OverlapViolation,
    },
};
use aifina_core::{Money, RoundingMode, apply_rational_rate};

/// Replacement facts to append atomically with the predecessor's supersession marker.
#[derive(Clone, Debug)]
pub struct RevisionSplit {
    /// A copy preserving prior estimates and history up to the cut.
    pub history: AssetRevision,
    /// Estimates and opening book value effective from the cut.
    pub successor: AssetRevision,
    /// Book and deferred-tax postings at the cut.
    pub effects: Vec<JournalEffect>,
}

fn split_at(
    old: &AssetRevision,
    change: EffectiveChange,
) -> Result<(AssetRevision, Money, Money), AssetError> {
    let date = change.effective_on;
    if change.locked_through.is_some_and(|locked| date <= locked) {
        return Err(AssetError::PeriodLocked);
    }
    old.validate()?;
    if date <= old.valid.valid_from || old.valid.valid_to.is_some_and(|end| date >= end) {
        return Err(AssetError::Overlap(OverlapViolation {
            predecessor: old.valid,
            effective_on: date,
        }));
    }
    let (book, tax) = old.balances_before(date, change.prior_units)?;
    let mut history = old.clone();
    history.valid.valid_to = Some(date);
    Ok((history, book, tax))
}

/// Preserve the original record and return a prospective half-open split.
pub fn supersede(old: &AssetRevision, command: ReviseAsset) -> Result<RevisionSplit, AssetError> {
    let (history, carrying, tax_basis) = split_at(old, command.change)?;
    let mut effects = Vec::new();
    let opening = match command.valuation {
        Valuation::Unchanged => carrying,
        Valuation::Revalue {
            fair_value,
            destination,
            tax_rate,
        } => {
            if !(0..=tax_rate.den()).contains(&tax_rate.num())
                || tax_rate.den() <= 0
                || fair_value.minor < 0
            {
                return Err(AssetError::Invalid("invalid revaluation"));
            }
            let delta = fair_value.checked_sub(carrying)?;
            let amount = Money::new(delta.minor.abs(), carrying.currency)?;
            let deferred_target = |book: Money| {
                apply_rational_rate(
                    book.checked_sub(tax_basis)?.minor,
                    tax_rate,
                    RoundingMode::HalfUp,
                )
            };
            let before = deferred_target(carrying)?;
            let after = deferred_target(fair_value)?;
            let (gain, loss, tax_account) = match destination {
                TaxDestination::Oci83 => ("83", "83", "83.09"),
                TaxDestination::Pnl99 => ("91.01", "91.02", "99"),
            };
            let asset = old.class.account();
            if delta.minor >= 0 {
                post(&mut effects, asset, gain, amount);
            } else {
                post(&mut effects, loss, asset, amount);
            }
            // Measure liability and asset movements separately when the difference changes sign.
            for (increase_dr, increase_cr, movement) in [
                (tax_account, "77", after.max(0) - before.max(0)),
                ("09", tax_account, before.min(0) - after.min(0)),
            ] {
                let (dr, cr) = if movement < 0 {
                    (increase_cr, increase_dr)
                } else {
                    (increase_dr, increase_cr)
                };
                post(
                    &mut effects,
                    dr,
                    cr,
                    Money::new(movement.abs(), carrying.currency)?,
                );
            }
            fair_value
        }
        Valuation::Impair { recoverable } => {
            let loss = carrying.checked_sub(recoverable)?;
            if recoverable.minor < 0 {
                return Err(AssetError::Invalid("negative recoverable amount"));
            }
            post(&mut effects, "91.02", impairment_account(old.class), loss);
            if loss.minor > 0 {
                recoverable
            } else {
                carrying
            }
        }
    };
    let mut successor = old.clone();
    successor.valid.valid_from = command.change.effective_on;
    successor.opening = opening;
    successor.estimate = command.estimate;
    successor.validate()?;
    Ok(RevisionSplit {
        history,
        successor,
        effects,
    })
}

fn impairment_account(class: AssetClass) -> &'static str {
    match class {
        AssetClass::Fixed | AssetClass::LeasePpa01_03 => "02.04",
        AssetClass::Intangible => "05.04",
    }
}

fn revise_estimate(
    old: &AssetRevision,
    change: EffectiveChange,
    estimate: BookEstimate,
) -> Result<RevisionSplit, AssetError> {
    supersede(
        old,
        ReviseAsset {
            change,
            estimate,
            valuation: Valuation::Unchanged,
        },
    )
}

/// Transfer an already capitalized investment into the prospective book schedule.
/// The caller owns consumption of the cost row and the separate tax election.
pub fn modernize(
    old: &AssetRevision,
    change: EffectiveChange,
    estimate: BookEstimate,
    cost: &CipCostItem,
) -> Result<RevisionSplit, AssetError> {
    let mut split = revise_estimate(old, change, estimate)?;
    if cost.key != old.key || old.class == AssetClass::LeasePpa01_03 {
        return Err(AssetError::Invalid("unowned or ineligible investment"));
    }
    let investment = cost.capitalize(old.class, CapitalCostSource::Supplier)?;
    split.successor.opening = split.successor.opening.checked_add(investment.amount)?;
    post(
        &mut split.effects,
        old.class.account(),
        investment.debit,
        investment.amount,
    );
    Ok(split)
}

impl RevisionSplit {
    /// Reverse a write-down on its immediate successor. The ceiling is the amount
    /// that would remain under the same consumption pattern without the loss.
    /// Use the outgoing production total at impairment to verify the original loss.
    pub fn reverse_impairment(
        &self,
        change: EffectiveChange,
        estimate: BookEstimate,
        recoverable: Money,
        units_at_impairment: i128,
    ) -> Result<Self, AssetError> {
        let current = &self.successor;
        let mut split = revise_estimate(current, change, estimate)?;
        let contra = impairment_account(current.class);
        let [loss] = self.effects.as_slice() else {
            return Err(AssetError::Invalid("expected an impairment"));
        };
        if self.history.key != current.key
            || self.history.class != current.class
            || self.history.valid.valid_to != Some(current.valid.valid_from)
            || (loss.debit, loss.credit) != ("91.02", contra)
            || loss.amount.minor <= 0
            || recoverable.minor < 0
        {
            return Err(AssetError::Invalid("invalid impairment reversal"));
        }
        self.history.validate()?;
        let (before_loss, _) = self
            .history
            .balances_before(current.valid.valid_from, units_at_impairment)?;
        if current.opening.checked_add(loss.amount)? != before_loss {
            return Err(AssetError::Invalid("loss differs from impairment history"));
        }
        let mut unimpaired = current.clone();
        unimpaired.opening = before_loss;
        let (ceiling, _) = unimpaired.balances_before(change.effective_on, change.prior_units)?;
        let carrying = split.successor.opening;
        let recovery = recoverable.checked_sub(carrying)?;
        let limit = ceiling.checked_sub(carrying)?;
        let gain = Money::new(recovery.minor.min(limit.minor).max(0), carrying.currency)?;
        split.successor.opening = carrying.checked_add(gain)?;
        post(&mut split.effects, contra, "91.01", gain);
        Ok(split)
    }
}

/// End depreciation at disposal. Append only the retained history and publish the fact atomically.
pub fn dispose_asset(
    old: &AssetRevision,
    change: EffectiveChange,
) -> Result<(AssetRevision, AssetDisposedEvent), AssetError> {
    let (history, carrying_amount, tax_basis) = split_at(old, change)?;
    Ok((
        history,
        AssetDisposedEvent {
            key: old.key.clone(),
            disposed_on: change.effective_on,
            carrying_amount,
            tax_basis,
        },
    ))
}
