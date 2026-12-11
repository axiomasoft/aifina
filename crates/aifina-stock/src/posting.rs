use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Transaction port. The caller retains the organization lock through commit or rollback.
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

/// Item-wide snapshot under the organization's stock posting lock.
#[derive(Clone, Debug)]
pub struct LockedItem<K = AccountId> {
    /// Locked organization.
    pub org: OrgId,
    /// Locked item across all variants and warehouses.
    pub item: PrefixedUlid,
    /// Highest sequence ever issued in this organization, or zero initially.
    pub last_lot_seq: i64,
    /// Locked layers, including every live layer of the item.
    pub lots: Vec<Lot<K>>,
}

/// Caller-assigned identity and basis of one physical posting.
#[derive(Clone, Debug)]
pub struct Posting {
    /// Unique movement identifier.
    pub id: PrefixedUlid,
    /// Posting basis reference.
    pub basis: PrefixedUlid,
}

impl Posting {
    pub(crate) fn movement<K>(&self, pool: &Pool<K>, qty: QtyMicro) -> Movement {
        Movement {
            id: self.id.clone(),
            basis: self.basis.clone(),
            position: pool.position.clone(),
            qty,
        }
    }
}

/// Inputs for a new root layer.
pub struct Receipt {
    /// Root stock identifier.
    pub lot: StockId,
    /// Receipt identity and basis.
    pub posting: Posting,
    /// Acquisition date of these goods.
    pub date: BusinessDate,
    /// Optional external trace identifier.
    pub trace: Option<String>,
    /// Optional same-org opening balance source.
    pub opening_lot: Option<PrefixedUlid>,
    /// Incoming positive quantity, cost and reserve.
    pub balance: Balance,
}

/// Complete transaction delta. Consumptions and adjustments belong to the outbound movement.
#[derive(Debug)]
pub struct PostingPlan<K = AccountId> {
    /// One physical movement, or outbound then inbound for transfers.
    pub movements: Vec<Movement>,
    /// Root or child layers to insert.
    pub created: Vec<Lot<K>>,
    /// Existing layers whose balance changed.
    pub updated: Vec<Lot<K>>,
    /// Immutable valued takes.
    pub consumptions: Vec<Consumption>,
    /// Nonzero AVCO_POOL_REBALANCE rows.
    pub adjustments: Vec<CostAdjustment>,
    /// Edges for transferred quantities.
    pub lineage: Vec<Lineage>,
}

impl<K> Default for PostingPlan<K> {
    fn default() -> Self {
        Self {
            movements: Vec::new(),
            created: Vec::new(),
            updated: Vec::new(),
            consumptions: Vec::new(),
            adjustments: Vec::new(),
            lineage: Vec::new(),
        }
    }
}

impl<K: Clone + Eq> LockedItem<K> {
    pub(crate) fn pool_total(&self, pool: &Pool<K>, method: Method) -> Result<Balance, StockError> {
        if self.org != pool.position.org || self.item != pool.position.item || self.last_lot_seq < 0
        {
            return Err(StockError::Invalid("pool outside locked item"));
        }
        let mut ids = BTreeSet::new();
        let mut sequences = BTreeSet::new();
        let mut total = Balance::zero(pool.currency);
        for lot in &self.lots {
            if lot.pool.position.org != self.org
                || lot.pool.position.item != self.item
                || !(1..=self.last_lot_seq).contains(&lot.seq)
                || !ids.insert(&lot.id)
                || !sequences.insert(lot.seq)
            {
                return Err(StockError::Invalid("invalid locked layer"));
            }
            if lot.balance.qty.0 > 0 && lot.method != method {
                return Err(StockError::ValuationLocked);
            }
            if lot.pool == *pool {
                total = total.add(lot.balance)?;
            }
        }
        Ok(total)
    }

    /// Plan a receipt and establish the method on its root.
    pub fn receive(
        &self,
        pool: &Pool<K>,
        method: Method,
        receipt: Receipt,
    ) -> Result<PostingPlan<K>, StockError> {
        let total = self.pool_total(pool, method)?;
        if receipt.balance.qty.0 <= 0 || self.lots.iter().any(|l| l.id == receipt.lot) {
            return Err(StockError::Invalid("invalid new lot"));
        }
        total.add(receipt.balance)?;
        let movement = receipt.posting.movement(pool, receipt.balance.qty);
        let lot = Lot {
            seq: self
                .last_lot_seq
                .checked_add(1)
                .ok_or(MoneyError::Overflow)?,
            origin: Origin {
                root: receipt.lot.clone(),
                date: receipt.date,
                trace: receipt.trace,
                opening_lot: receipt.opening_lot,
                movement: movement.id.clone(),
                initial: receipt.balance,
            },
            id: receipt.lot,
            pool: pool.clone(),
            method,
            balance: receipt.balance,
        };
        Ok(PostingPlan {
            movements: vec![movement],
            created: vec![lot],
            ..Default::default()
        })
    }

    /// Plan an issue against exactly one pool.
    pub fn issue(
        &self,
        pool: &Pool<K>,
        method: Method,
        take: QtyMicro,
        posting: &Posting,
    ) -> Result<PostingPlan<K>, StockError> {
        let total = self.pool_total(pool, method)?;
        let layers = self
            .lots
            .iter()
            .filter(|l| l.pool == *pool && l.balance.qty.0 > 0)
            .cloned()
            .collect();
        let mut plan = PostingPlan::default();
        valuation::consume(layers, total, take, method, &mut plan)?;
        plan.movements
            .push(posting.movement(pool, QtyMicro(-take.0)));
        Ok(plan)
    }

    /// Plan both legs, requesting one fresh identifier per consumed parent.
    pub fn transfer(
        &self,
        pools: (&Pool<K>, &Pool<K>),
        method: Method,
        take: QtyMicro,
        outbound: &Posting,
        inbound_id: PrefixedUlid,
        mut child_id: impl FnMut() -> StockId,
    ) -> Result<PostingPlan<K>, StockError> {
        let (source, destination) = pools;
        if source.position == destination.position
            || source.position.variant != destination.position.variant
            || source.currency != destination.currency
            || outbound.id == inbound_id
        {
            return Err(StockError::Invalid(
                "invalid transfer destination or movement",
            ));
        }
        let mut plan = self.issue(source, method, take, outbound)?;
        let mut total = self.pool_total(destination, method)?;
        let inbound = Posting {
            id: inbound_id,
            basis: outbound.basis.clone(),
        }
        .movement(destination, take);
        let parents: BTreeMap<_, _> = plan.updated.iter().map(|lot| (&lot.id, lot)).collect();
        let mut ids: BTreeSet<_> = self.lots.iter().map(|lot| lot.id.clone()).collect();
        let mut seq = self.last_lot_seq;
        for consumption in &plan.consumptions {
            let parent = parents
                .get(&consumption.lot)
                .ok_or(StockError::Invalid("missing consumed parent"))?;
            let balance = consumption.released;
            total = total.add(balance)?;
            let id = child_id();
            if !ids.insert(id.clone()) {
                return Err(StockError::Invalid("duplicate child lot"));
            }
            seq = seq.checked_add(1).ok_or(MoneyError::Overflow)?;
            plan.lineage.push(Lineage {
                parent: (parent.id.clone(), parent.seq),
                child: (id.clone(), seq),
                qty: balance.qty,
            });
            plan.created.push(Lot {
                id,
                seq,
                pool: destination.clone(),
                method,
                balance,
                origin: Origin {
                    movement: inbound.id.clone(),
                    opening_lot: None,
                    initial: balance,
                    ..parent.origin.clone()
                },
            });
        }
        plan.movements.push(inbound);
        Ok(plan)
    }
}
