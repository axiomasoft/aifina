//! Transaction-independent warehouse movements, valuation and lot lineage
//! (thin product facade over [`erp_sdk_stock`] preserving `AccountId` defaults).
#![forbid(unsafe_code)]

pub use erp_sdk_stock::{
    Balance, Consumption, CostPool, CostPoolKey, Custody, Lineage, Method, Movement, Origin,
    Position, Posting, Receipt, StockError, stocktake,
};
use aifina_core::{AccountId, OrgId, PrefixedUlid};

/// Provisional valuation of a physical issue and FIFO settlement with `AccountId` defaults.
pub mod shortage {
    use aifina_core::AccountId;

    /// Outstanding quantity and provisional carrying cost defaulting to [`AccountId`].
    pub type ShortPosition<K = AccountId> = erp_sdk_stock::shortage::ShortPosition<K>;
    /// Immutable cover fact defaulting to [`AccountId`].
    pub type ShortCover<K = AccountId> = erp_sdk_stock::shortage::ShortCover<K>;
}

/// Isolated cost pool defaulting to accounting [`AccountId`].
pub type Pool<K = AccountId> = erp_sdk_stock::Pool<K>;
/// Item-wide snapshot defaulting to accounting [`AccountId`].
pub type LockedItem<K = AccountId> = erp_sdk_stock::LockedItem<K>;
/// Warehouse posting plan defaulting to accounting [`AccountId`].
pub type PostingPlan<K = AccountId> = erp_sdk_stock::PostingPlan<K>;
/// Immutable warehouse lot defaulting to accounting [`AccountId`].
pub type Lot<K = AccountId> = erp_sdk_stock::Lot<K>;
/// Short position defaulting to accounting [`AccountId`].
pub type ShortPosition<K = AccountId> = erp_sdk_stock::shortage::ShortPosition<K>;
/// Short cover defaulting to accounting [`AccountId`].
pub type ShortCover<K = AccountId> = erp_sdk_stock::shortage::ShortCover<K>;

/// Transaction port for `AccountId`-keyed warehouse posting.
pub trait StockPostingPort {
    /// Adapter-specific transaction error.
    type Error;
    /// Read all live pools for this item and the organization's latest allocated sequence.
    fn lock_item(
        &mut self,
        org: &OrgId,
        item: &PrefixedUlid,
    ) -> impl Future<Output = Result<LockedItem, Self::Error>> + Send;
    /// Apply every row of a single validated plan in the current transaction.
    fn apply(&mut self, plan: &PostingPlan)
    -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// Re-exported pure inventory/costing engine from `aifina-sdk-inventory`.
pub use aifina_sdk_inventory as sdk_inventory;
