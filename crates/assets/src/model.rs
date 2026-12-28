//! Asset identity, effective estimates and immutable posting facts.
pub use aifina_core::AssetId;
use aifina_core::{
    BusinessDate, Money, MoneyError, OrgId, QtyScaled11, domain::temporal::ValidInterval,
};

/// Identifies one object in its owning organization.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct AssetKey {
    /// Tenant owning the subledger.
    pub org_id: OrgId,
    /// Stable object across revisions.
    pub asset_id: AssetId,
}

/// Balance sheet classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssetClass {
    /// Tangible fixed asset.
    Fixed,
    /// Identifiable intangible asset.
    Intangible,
    /// Lease right of use carried on account 01.03.
    LeasePpa01_03,
}

impl AssetClass {
    pub(crate) const fn account(self) -> &'static str {
        match self {
            Self::Fixed => "01",
            Self::LeasePpa01_03 => "01.03",
            Self::Intangible => "04",
        }
    }
}

/// Book depreciation policy for the remaining basis.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DepreciationMethod {
    /// Equal monthly weights.
    Linear,
    /// Decreasing monthly weights (sum of the remaining service months' digits).
    Diminishing,
    /// Physical output over expected remaining production.
    UnitsOfProd(QtyScaled11),
}

/// Estimates elected prospectively for the book schedule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BookEstimate {
    /// Expected proceeds net of disposal costs.
    pub salvage: Money,
    /// Remaining useful life from the revision start.
    pub months: u32,
    /// Pattern of consumption.
    pub method: DepreciationMethod,
}

/// Independent linear tax schedule, preserved through book estimate changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TaxSchedule {
    /// First depreciation period.
    pub start: BusinessDate,
    /// Amount after commissioning bonus, without book salvage deduction.
    pub basis: Money,
    /// Tax useful life.
    pub months: u32,
}

/// Immutable effective version of an object's carrying value and estimates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetRevision {
    /// Object and tenant.
    pub key: AssetKey,
    /// Classification driving accounting roles.
    pub class: AssetClass,
    /// Half-open business-time interval.
    pub valid: ValidInterval,
    /// Net carrying amount before the first period of this version.
    pub opening: Money,
    /// Remaining book estimates.
    pub estimate: BookEstimate,
    /// Separate tax schedule.
    pub tax: TaxSchedule,
}

/// A replacement would overlap or fall outside its predecessor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlapViolation {
    /// Predecessor interval.
    pub predecessor: ValidInterval,
    /// Requested boundary.
    pub effective_on: BusinessDate,
}

/// Domain rejections returned before producing effects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AssetError {
    /// Invalid estimate, amount, physical production or policy.
    Invalid(&'static str),
    /// An amount exceeded bounds or used the wrong currency.
    Money(MoneyError),
    /// The proposed boundary cannot split the version.
    Overlap(OverlapViolation),
    /// The effective date is already posted and locked.
    PeriodLocked,
    /// Period end does not belong to this version.
    OutsideRevision,
}
impl From<MoneyError> for AssetError {
    fn from(value: MoneyError) -> Self {
        Self::Money(value)
    }
}

/// BU and NU expense for one month, with the amount still carried on each book.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetDepreciationEntry {
    /// Owning organization and object.
    pub key: AssetKey,
    /// Book classification.
    pub class: AssetClass,
    /// Month end.
    pub period_end: BusinessDate,
    /// Book charge.
    pub bu: Money,
    /// Tax charge.
    pub nu: Money,
    /// Book carrying value after this entry.
    pub closing_nbv: Money,
    /// Tax basis remaining after this entry.
    pub closing_nu: Money,
}

/// Fact emitted when an object leaves the books.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetDisposedEvent {
    /// Object disposed.
    pub key: AssetKey,
    /// Effective disposal date.
    pub disposed_on: BusinessDate,
    /// Net book amount derecognized.
    pub carrying_amount: Money,
    /// Remaining tax basis derecognized.
    pub tax_basis: Money,
}
