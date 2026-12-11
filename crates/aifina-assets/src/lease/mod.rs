//! Lessee schedules, prospective changes and transaction-local journal effects.
pub mod commands;
pub mod discounting_engine;
pub mod fixed_discount_math;
pub mod lifecycle_service;

use crate::model::{AssetError, AssetKey};
use aifina_core::{BusinessDate, Money, PrefixedUlid, RationalRate, RoundingMode};

/// Measurement election supplied by the accounting policy.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LeaseMode {
    /// Recognize the present value of contractual installments.
    Discounted,
    /// PPA_UNDISCOUNTED_SME election.
    #[serde(rename = "PPA_UNDISCOUNTED_SME")]
    UndiscountedSme,
    /// SHORT_OR_LOW_VALUE_001 exemption, with rent expensed as incurred.
    #[serde(rename = "SHORT_OR_LOW_VALUE_001")]
    ShortOrLowValue,
}

/// Position of each net contractual payment within its service interval.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PaymentTiming {
    /// Beginning of the interval.
    Advance,
    /// End of the interval.
    Arrears,
}

/// Annual rate convention for the payment stream.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[serde(tag = "method", content = "value")]
pub enum DiscountMethod {
    /// MONTHLY_NOMINAL annual nominal rate divided by twelve.
    MonthlyNominal(RationalRate),
    /// DAILY_ACT_365 effective annual yield compounded over actual days.
    #[serde(rename = "DAILY_ACT_365")]
    DailyAct365(RationalRate),
    /// XIRR_EXACT implicit annual yield from a known present value.
    XirrExact(Money),
}

/// A monthly service interval ends at the next boundary (exclusive).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Installment {
    /// Next service boundary.
    pub until: BusinessDate,
    /// Contractual rent exclusive of recoverable VAT.
    pub net: Money,
    /// Separately invoiced recoverable VAT.
    pub vat: Money,
}

/// Contract terms at recognition or the start of a prospective revision.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct LeaseTerms {
    /// Inclusive first service date.
    pub start: BusinessDate,
    /// Full ordered stream from this boundary.
    pub installments: Vec<Installment>,
    /// Payment due convention.
    pub timing: PaymentTiming,
    /// Policy election.
    pub mode: LeaseMode,
    /// Contractual or implicit annual rate.
    pub discount: DiscountMethod,
    /// Explicit rounding of ledger postings to minor units.
    pub rounding: RoundingMode,
}

/// Two independent carrying amounts on the lessee's books.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseBalances {
    /// LEASE_ROU carrying amount, net of depreciation.
    pub rou: Money,
    /// LEASE_LIABILITY carrying amount.
    pub liability: Money,
}

/// Immutable installment measurement with reconciled opening and closing values.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LeasePeriod {
    /// Inclusive service start.
    pub from: BusinessDate,
    /// Service end and rent components.
    pub payment: Installment,
    /// Balance before any cash due at the start of this period.
    pub opening: LeaseBalances,
    /// Effective-interest charge.
    pub interest: Money,
    /// Reduction of liability, net of interest (signed).
    pub principal: Money,
    /// Straight-line ROU charge.
    pub depreciation: Money,
    /// Carrying values at period close.
    pub closing: LeaseBalances,
}

/// Lease identity combines the contract and its tenant-owned ROU object.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LeaseKey {
    /// Asset and organization.
    pub asset: AssetKey,
    /// Stable contract identifier.
    pub contract_id: PrefixedUlid,
}

/// Transaction-scoped port. Implementations persist effects atomically with state.
pub trait LeaseRepository {
    /// Read a lease by tenant, asset and contract.
    fn load(&mut self, key: &LeaseKey) -> Result<Option<lifecycle_service::Lease>, AssetError>;
    /// Compare the previous version (None for creation) before appending the transition.
    fn save(
        &mut self,
        previous_version: Option<u64>,
        next: &commands::LeaseTransition,
    ) -> Result<(), AssetError>;
}

#[cfg(test)]
mod tests;
