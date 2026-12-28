use super::{HrEmploymentRecord, PayCalcRegisterRecord};
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, RationalRate};
use std::collections::BTreeMap;
use std::ops::{Range, RangeInclusive};

/// Signed PackData catalog attributes, projected by the writer from its trusted installation.
pub type CatalogAttributes = BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>;
/// One local day/shift interval, in minutes from midnight with an exclusive end.
pub type Shift = (BusinessDate, Range<u16>);
/// Source event clipped to one day (a multi-day source may occur on several days).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeEvent {
    /// Source document or schedule revision.
    pub source: PrefixedUlid,
    /// Catalog event key.
    pub kind: String,
    /// Effective local interval.
    pub shift: Shift,
}
/// Posted register difference with its causal link. Periods and revision come from the plan.
pub struct RegisterDelta {
    /// Component key.
    pub component: String,
    /// Signed catalog tax group.
    pub group: String,
    /// Difference from all prior layers.
    pub amount: Money,
    /// Difference in thousandths of a shift.
    pub worked_milli: i64,
    /// Latest posted row, absent for the first layer.
    pub predecessor: Option<PrefixedUlid>,
}
/// Correction for one employment, economic month and currency.
pub struct Revision<'a> {
    /// Verified revision ID, open posting month and affected economic month.
    pub revision: (&'a PrefixedUlid, &'a str, &'a str),
    /// District key for applicable territorial rate limits.
    pub district: Option<&'a str>,
    /// Full monthly salary.
    pub salary: Money,
    /// Non-overlapping shift intervals in the affected period.
    pub schedule: &'a [Shift],
    /// Effective attendance events after applying the correction.
    pub events: &'a [TimeEvent],
    /// Active dependent components and contractual rates, keyed by component.
    pub supplements: &'a BTreeMap<String, RationalRate>,
    /// Posted layers in posting order (oldest first), with ledger currency.
    pub history: &'a [(CurrencyCode, PayCalcRegisterRecord)],
}
/// Verified, unrevoked offset authority loaded by the writer for an authorized collection kind.
pub struct OffsetAuthority {
    /// Verified collection authority kind from the stored document.
    pub kind: String,
    /// Employee and debt to which the authority applies.
    pub subject: (PrefixedUlid, PrefixedUlid),
    /// Inclusive validity dates.
    pub dates: RangeInclusive<BusinessDate>,
    /// Authorized amount still unused.
    pub remaining: Money,
}
/// One installment. Monetary inputs are minor units of the actual payment currency.
pub struct Payment<'a> {
    /// Cash date.
    pub date: BusinessDate,
    /// Current installment before withholding.
    pub actual: Money,
    /// Total planned payment.
    pub planned_minor: i64,
    /// Prior installments of this payment plan.
    pub prior_paid_minor: i64,
    /// Signed taxable rows and brought-forward negative balances, keyed by tax group.
    pub bases: &'a [(String, Money)],
    /// Previously issued cash and corrected accrued entitlement for this debt, net of recoveries.
    pub paid_and_accrued: (i64, i64),
    /// Debt identity and its previously posted balance.
    pub debt: (&'a PrefixedUlid, i64),
    /// Aggregate collection class and amount already withheld from this tranche.
    pub withholding: (&'a str, i64),
    /// Retro offsets already taken from this tranche (included in total withheld).
    pub prior_offset_minor: i64,
    /// Optional authority verified by the transaction host.
    pub authority: Option<&'a OffsetAuthority>,
}
/// Operation admitted by the host inside its open write transaction.
pub enum Adjustment<'a> {
    /// Recalculate a verified revision.
    Retro(Revision<'a>),
    /// Calculate a payment and changes to balances.
    Tranche(Payment<'a>),
}
/// Internal typed input. The writer supplies this after slot, period and sensitive-scope checks.
pub struct AdjustmentSnapshot<'a> {
    /// Organization admitted by the writer.
    pub org: &'a OrgId,
    /// Employment and its canonical employee admitted by the writer.
    pub employment: &'a HrEmploymentRecord,
    /// Owner, content SHA-256 and attributes of its trusted ACTIVE install.
    pub active_policy: (&'a OrgId, [u8; 32], &'a CatalogAttributes),
    /// Operation-specific evidence.
    pub operation: Adjustment<'a>,
}
/// Only effects to apply inside the existing command transaction.
pub enum AdjustmentEffects {
    /// New register layers and replacement time owners, including displaced leave source IDs.
    Retro {
        /// Source revision for every delta, posting month and economic month.
        revision: (PrefixedUlid, String, String),
        /// Nonzero signed layers.
        deltas: Vec<RegisterDelta>,
        /// Winning intervals and leave sources eligible for rescheduling.
        owners: Vec<(TimeEvent, Vec<PrefixedUlid>)>,
    },
    /// Payment, offset and balance effects in the actual payment currency.
    Tranche {
        /// Nonnegative taxable cash amounts by group.
        cash_bases: BTreeMap<String, Money>,
        /// Negative carry balances by balance key (zero clears a previous balance).
        carry: BTreeMap<String, Money>,
        /// Net cash after all deductions.
        net: Money,
        /// Additional offset taken on this payment.
        offset: Money,
        /// Signed account key, residual debt and movement from its posted balance.
        balance: (String, Money, Money),
    },
}
/// Pure result bound to the exact active pack used by the calculation.
pub struct AdjustmentPlan {
    /// Installed content digest.
    pub pack_sha256: [u8; 32],
    /// Effects of the admitted operation.
    pub effects: AdjustmentEffects,
}
