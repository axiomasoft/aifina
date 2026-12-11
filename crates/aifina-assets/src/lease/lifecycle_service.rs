//! Recognition, ordered accrual, prospective remeasurement and derecognition.
use super::{
    LeaseBalances, LeaseKey, LeaseMode, LeasePeriod, LeaseTerms, PaymentTiming,
    commands::{AccrueLease, LeaseEffects, LeaseTransition, ModifyLease, RecognizeLease},
    discounting_engine::{depreciate, measure},
};
use crate::{
    commands::{EffectiveChange, post},
    model::{AssetClass, AssetError},
};
use aifina_core::{BusinessDate, Money, MoneyError, RationalRate};
use aifina_ledger::domain::month_close::inputs::{
    BalanceNature, DeferredTaxObjectInput, Pbu18Origin,
};

const LIABILITY: &str = "76.07";
const ROU: &str = AssetClass::LeasePpa01_03.account();
const DEPR: &str = "02.03";

/// Aggregate at its most recently posted boundary.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Lease {
    /// Tenant-scoped immutable identity.
    key: LeaseKey,
    /// All periods, including the closed prefix retained on remeasurement.
    periods: Vec<LeasePeriod>,
    /// Count of posted service periods.
    closed: usize,
    /// Current recognition election.
    terms: LeaseTerms,
    /// Prepaid installment already posted at initial recognition.
    prepaid: bool,
    /// Net carrying values after the last operation.
    balances: LeaseBalances,
    accumulated: Money,
    terminated: bool,
    revision: u32,
    version: u64,
}

fn unlocked(date: BusinessDate, lock: Option<BusinessDate>) -> Result<(), AssetError> {
    if lock.is_some_and(|through| date <= through) {
        return Err(AssetError::PeriodLocked);
    }
    Ok(())
}

/// Create the right of use and liability. An advance due immediately is accrued
/// to the supplier at commencement and excluded from the outstanding liability.
pub fn recognize(command: RecognizeLease) -> Result<LeaseTransition, AssetError> {
    let terms = command.terms;
    unlocked(terms.start, command.locked_through)?;
    let schedule = measure(&terms)?;
    let first = &schedule.periods[0];
    let mut balances = first.opening;
    let zero = Money::zero(balances.rou.currency);
    let mut effects = LeaseEffects::default();
    let prepaid =
        terms.timing == PaymentTiming::Advance && terms.mode != LeaseMode::ShortOrLowValue;
    post(&mut effects.rsbu, ROU, LIABILITY, balances.rou);
    if prepaid {
        balances.liability = balances.liability.checked_sub(first.payment.net)?;
        post(&mut effects.rsbu, LIABILITY, "60", first.payment.net);
    }
    Ok(LeaseTransition {
        lease: Lease {
            key: command.key,
            periods: schedule.periods,
            closed: 0,
            terms,
            prepaid,
            balances,
            accumulated: zero,
            terminated: false,
            revision: 1,
            version: 1,
        },
        effects,
    })
}

impl Lease {
    /// Owning organization, ROU object and stable contract.
    pub fn key(&self) -> &LeaseKey {
        &self.key
    }
    /// Terms of the current revision, including the explicit rounding election.
    pub fn terms(&self) -> &LeaseTerms {
        &self.terms
    }
    /// First schedule index eligible for accrual.
    pub fn posted_periods(&self) -> usize {
        self.closed
    }
    /// Whether a termination has been posted.
    pub fn is_terminated(&self) -> bool {
        self.terminated
    }
    /// Current optimistic concurrency token.
    pub fn version(&self) -> u64 {
        self.version
    }
    /// Schedule revision, starting at one on recognition.
    pub fn revision(&self) -> u32 {
        self.revision
    }
    /// Contractual service periods in posting order.
    pub fn periods(&self) -> &[LeasePeriod] {
        &self.periods
    }
    /// Paired LEASE_ROU asset and LEASE_LIABILITY obligation.
    pub fn balances(&self) -> LeaseBalances {
        self.balances
    }
    /// Month-close PBU 18 inputs, with the prior signed difference for each leg.
    pub fn deferred_tax_pair(
        &self,
        rate: RationalRate,
        opening_td: [i64; 2],
    ) -> [DeferredTaxObjectInput; 2] {
        let objects = [
            (
                "LEASE_ROU",
                BalanceNature::Asset,
                self.key.asset.asset_id.as_prefixed(),
                self.balances.rou,
            ),
            (
                "LEASE_LIABILITY",
                BalanceNature::Liability,
                &self.key.contract_id,
                self.balances.liability,
            ),
        ];
        std::array::from_fn(|i| {
            let (kind, nature, id, carrying) = objects[i];
            DeferredTaxObjectInput {
                pbu18_category: "LEASE".into(),
                pbu18_origin: Pbu18Origin::Pnl99,
                object_kind: kind.into(),
                balance_nature: nature,
                object_ulid: id.clone(),
                carrying_bu_minor: carrying.minor,
                carrying_nu_minor: 0,
                opening_td_minor: opening_td[i],
                rate,
                prior_rate: None,
                source_document_id: None,
            }
        })
    }

    /// Net principal maturing in the next twelve calendar months from the open boundary.
    pub fn current_principal(&self) -> Result<Money, AssetError> {
        let outstanding = self.balances.liability;
        let future = &self.periods[self.closed..];
        let Some(first) = future.first() else {
            return Ok(Money::zero(outstanding.currency));
        };
        let start = first.from.inner();
        let year = start.year() + 1;
        let month = start.month();
        let limit_day = BusinessDate::new(year, month, 1)?.inner().days_in_month();
        let horizon = BusinessDate::new(year, month, start.day().min(limit_day))?;
        let remaining = future
            .iter()
            .take_while(|row| match self.terms.timing {
                PaymentTiming::Arrears => row.payment.until <= horizon,
                PaymentTiming::Advance => row.from < horizon,
            })
            .last()
            .map_or(outstanding, |row| row.closing.liability);
        Ok(Money::new(
            (outstanding.minor - remaining.minor).max(0),
            outstanding.currency,
        )?)
    }

    fn next(&self) -> Result<&LeasePeriod, AssetError> {
        if self.terminated {
            return Err(AssetError::Invalid("terminated lease"));
        }
        self.periods
            .get(self.closed)
            .ok_or(AssetError::OutsideRevision)
    }

    fn check_boundary(&self, change: EffectiveChange) -> Result<(), AssetError> {
        unlocked(change.effective_on, change.locked_through)?;
        let boundary = self
            .periods
            .get(self.closed)
            .map(|p| p.from)
            .or_else(|| self.periods.last().map(|p| p.payment.until));
        if self.terminated || boundary != Some(change.effective_on) {
            return Err(AssetError::OutsideRevision);
        }
        Ok(())
    }

    fn transition(mut self, effects: LeaseEffects) -> Result<LeaseTransition, AssetError> {
        self.version = self.version.checked_add(1).ok_or(MoneyError::Overflow)?;
        Ok(LeaseTransition {
            lease: self,
            effects,
        })
    }

    /// Post one service period and its supplier invoice, separating BU and NU.
    pub fn accrue(&self, command: AccrueLease) -> Result<LeaseTransition, AssetError> {
        unlocked(command.period_end, command.locked_through)?;
        let row = self.next()?;
        if command.period_end != row.payment.until.checked_add_days(-1)? {
            return Err(AssetError::OutsideRevision);
        }
        let mut effects = LeaseEffects::default();
        post(&mut effects.rsbu, "91.02", LIABILITY, row.interest);
        post(&mut effects.rsbu, "26", DEPR, row.depreciation);
        if !self.prepaid {
            let account = if self.terms.mode == LeaseMode::ShortOrLowValue {
                "26"
            } else {
                LIABILITY
            };
            post(&mut effects.rsbu, account, "60", row.payment.net);
        }
        post(&mut effects.rsbu, "19", "60", row.payment.vat);
        post(&mut effects.nu, "26", "60", row.payment.net);
        let mut next = self.clone();
        next.accumulated = next.accumulated.checked_add(row.depreciation)?;
        next.closed += 1;
        next.balances = row.closing;
        next.prepaid = false;
        next.transition(effects)
    }

    /// Adjust the open ROU by the liability delta. A decrease beyond remaining
    /// carrying value is recognized in earnings at the effective boundary.
    pub fn modify(&self, command: ModifyLease) -> Result<LeaseTransition, AssetError> {
        self.check_boundary(command.change)?;
        let terms = command.remaining;
        if terms.start != command.change.effective_on
            || terms.mode != self.terms.mode
            || self.prepaid
        {
            return Err(AssetError::Invalid("incompatible remaining lease terms"));
        }
        let mut revised = measure(&terms)?.periods;
        let liability = revised[0].opening.liability;
        let delta = liability.checked_sub(self.balances.liability)?;
        let old = self.balances.rou;
        let mut effects = LeaseEffects::default();
        let rou = if delta.minor < 0 {
            let reduction = Money::new((-delta.minor).min(old.minor), old.currency)?;
            post(&mut effects.rsbu, LIABILITY, ROU, reduction);
            post(
                &mut effects.rsbu,
                LIABILITY,
                "91.01",
                Money::new(-delta.minor - reduction.minor, old.currency)?,
            );
            old.checked_sub(reduction)?
        } else {
            post(&mut effects.rsbu, ROU, LIABILITY, delta);
            old.checked_add(delta)?
        };
        depreciate(&mut revised, rou, terms.rounding)?;
        let mut next = self.clone();
        next.periods.truncate(next.closed);
        next.periods.extend(revised);
        next.terms = terms;
        next.balances = LeaseBalances { rou, liability };
        next.revision = next.revision.checked_add(1).ok_or(MoneyError::Overflow)?;
        next.transition(effects)
    }

    /// Derecognize the remaining obligation and gross ROU, clearing accumulated
    /// depreciation and recognizing the difference in earnings (full termination).
    pub fn terminate(&self, change: EffectiveChange) -> Result<LeaseTransition, AssetError> {
        self.check_boundary(change)?;
        let LeaseBalances { rou, liability } = self.balances;
        let mut effects = LeaseEffects::default();
        post(&mut effects.rsbu, DEPR, ROU, self.accumulated);
        post(
            &mut effects.rsbu,
            LIABILITY,
            ROU,
            Money::new(rou.minor.min(liability.minor), rou.currency)?,
        );
        post(
            &mut effects.rsbu,
            LIABILITY,
            "91.01",
            liability.checked_sub(rou)?,
        );
        post(&mut effects.rsbu, "91.02", ROU, rou.checked_sub(liability)?);
        let zero = Money::zero(rou.currency);
        let mut next = self.clone();
        next.periods.truncate(next.closed);
        next.balances = LeaseBalances {
            rou: zero,
            liability: zero,
        };
        next.accumulated = zero;
        next.terminated = true;
        next.transition(effects)
    }
}
