//! Transaction-independent warehouse movements, valuation and lot lineage.
#![forbid(unsafe_code)]

mod posting;
pub mod shortage;
pub mod stocktake;
#[cfg(test)]
mod tests;
mod valuation;

use std::fmt;

use aifina_core::{
    AccountId, AllocationError, BusinessDate, CurrencyCode, Money, MoneyError, OrgId, PrefixedUlid,
    QtyMicro, StockId,
};
pub use posting::{LockedItem, Posting, PostingPlan, Receipt, StockPostingPort};

/// Ledger-agnostic cost pool discriminator decoupling warehouse valuation from accounting `AccountId`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CostPoolKey(String);

impl CostPoolKey {
    /// Parses a non-empty cost pool key (e.g. account ULID, warehouse cost center, or custom group).
    pub fn parse(raw: impl Into<String>) -> Result<Self, StockError> {
        let value = raw.into();
        if value.trim().is_empty() || value.len() > 128 {
            return Err(StockError::Invalid("invalid cost pool key"));
        }
        Ok(Self(value))
    }

    /// Underlying cost pool key string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CostPoolKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<AccountId> for CostPoolKey {
    fn from(account: AccountId) -> Self {
        Self(account.as_str().to_owned())
    }
}

/// Physical custody of a warehouse position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Custody {
    /// Inventory owned and held locally.
    Own,
    /// Inventory in transit or held by an agent.
    InTransitAgent,
    /// Consignor-owned inventory held off balance.
    ConsignmentOffBalance,
    /// Customer-owned materials held off balance.
    CustomerMaterialsOffBalance,
}

/// Physical dimensions shared by receipts, issues and warehouse movements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    /// Organization that owns the register.
    pub org: OrgId,
    /// Item whose valuation method is locked across pools.
    pub item: PrefixedUlid,
    /// Mandatory item variant.
    pub variant: PrefixedUlid,
    /// Location of physical stock.
    pub warehouse: PrefixedUlid,
    /// Custody at this location.
    pub custody: Custody,
}

/// Isolated cost pool parameterized by its ledger/cost-pool key (`Option<CostPoolKey>` when
/// decoupled from accounting; defaults to `AccountId` for legacy storage adapters).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pool<K = AccountId> {
    /// Physical stock position.
    pub position: Position,
    /// Optional ledger-agnostic cost pool key (`Option<CostPoolKey>`) or legacy `AccountId`.
    pub account: K,
    /// Currency of every amount in the pool.
    pub currency: CurrencyCode,
}

/// Decoupled warehouse cost pool with optional [`CostPoolKey`] (zero `AccountId` dependency).
pub type CostPool = Pool<Option<CostPoolKey>>;

impl CostPool {
    /// Creates a decoupled cost pool with an optional [`CostPoolKey`].
    #[must_use]
    pub const fn with_cost_pool(
        position: Position,
        account: Option<CostPoolKey>,
        currency: CurrencyCode,
    ) -> Self {
        Self {
            position,
            account,
            currency,
        }
    }

    /// Creates a physical-only warehouse pool with no ledger account (`account: None`).
    #[must_use]
    pub const fn unassigned(position: Position, currency: CurrencyCode) -> Self {
        Self {
            position,
            account: None,
            currency,
        }
    }
}

impl Pool<AccountId> {
    /// Converts a legacy `AccountId`-keyed pool into a decoupled [`CostPool`].
    #[must_use]
    pub fn into_cost_pool(self) -> CostPool {
        Pool {
            position: self.position,
            account: Some(CostPoolKey::from(self.account)),
            currency: self.currency,
        }
    }
}

/// Item valuation fixed by the first receipt while stock remains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// First acquisition date, then organization-wide lot sequence.
    Fifo,
    /// Moving weighted average with lot-keyed allocation.
    Avco,
}

/// Quantity and same-currency amounts of a lot or consumption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Balance {
    /// Quantity in millionths of a unit.
    pub qty: QtyMicro,
    /// Historical or allocated cost.
    pub cost: Money,
    /// Impairment reserve.
    pub reserve: Money,
}

/// Identity and immutable acquisition facts for a cost layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    /// Original root lot, including after successive transfers.
    pub root: StockId,
    /// Acquisition date of the original goods.
    pub date: BusinessDate,
    /// Optional external traceability reference.
    pub trace: Option<String>,
    /// Imported opening balance, set only on its operational root.
    pub opening_lot: Option<PrefixedUlid>,
    /// Inbound physical movement for this layer.
    pub movement: PrefixedUlid,
    /// Initial quantity, cost and reserve for this layer.
    pub initial: Balance,
}

/// An operational layer and its current balance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lot<K = AccountId> {
    /// Operational stock identifier.
    pub id: StockId,
    /// Monotonic sequence within the organization.
    pub seq: i64,
    /// Physical and financial dimensions.
    pub pool: Pool<K>,
    /// Method in force when the layer was received.
    pub method: Method,
    /// Immutable receipt facts.
    pub origin: Origin,
    /// Remaining quantity, cost and reserve.
    pub balance: Balance,
}

/// Physical register entry, free of valuation data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Movement {
    /// Movement identifier.
    pub id: PrefixedUlid,
    /// Physical dimensions.
    pub position: Position,
    /// Document or other posting basis.
    pub basis: PrefixedUlid,
    /// Signed nonzero movement quantity.
    pub qty: QtyMicro,
}

/// Valued quantity removed from one parent layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consumption {
    /// Source lot.
    pub lot: StockId,
    /// Released quantity, cost and reserve.
    pub released: Balance,
}

/// Nonzero AVCO_POOL_REBALANCE change to a layer's carrying cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CostAdjustment {
    /// Revalued lot.
    pub lot: StockId,
    /// Signed delta after accounting for the consumption.
    pub delta: Money,
}

/// Transfer of physical quantity from one lot to a successor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lineage {
    /// Parent identifier and persisted sequence.
    pub parent: (StockId, i64),
    /// Child identifier and newly allocated sequence.
    pub child: (StockId, i64),
    /// Positive transferred quantity.
    pub qty: QtyMicro,
}

/// Stock planning failures before any register writes.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StockError {
    /// HTTP 409 when any pool of the item still carries the old method.
    #[error("aifina.inventory.valuation_locked_by_stock")]
    ValuationLocked,
    /// A positive take exceeds the source pool.
    #[error("insufficient stock")]
    Insufficient,
    /// Invalid dimensions, quantity, balance or lot identity.
    #[error("invalid stock posting: {0}")]
    Invalid(&'static str),
    /// Integer or currency validation failed.
    #[error(transparent)]
    Money(#[from] MoneyError),
    /// A keyed allocation failed.
    #[error(transparent)]
    Allocation(#[from] AllocationError),
}

impl StockError {
    /// Status for command adapters reporting a posting failure.
    pub fn status(&self) -> u16 {
        match self {
            Self::ValuationLocked | Self::Insufficient => 409,
            _ => 422,
        }
    }
}
