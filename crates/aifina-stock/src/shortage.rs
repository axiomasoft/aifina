//! Provisional valuation of a physical issue and FIFO settlement by subsequent receipts.
use crate::{valuation::prorate, *};
use std::collections::BTreeSet;

/// Outstanding quantity and provisional carrying cost from one sale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortPosition<K = AccountId> {
    /// Identity of the short, shared with the single outbound movement.
    pub id: PrefixedUlid,
    /// Order or document that authorized the issue.
    pub basis: PrefixedUlid,
    /// Physical and financial dimensions.
    pub pool: Pool<K>,
    /// Original sale date for FIFO and late cost routing.
    pub sale_economic_date: BusinessDate,
    /// Uncovered quantity.
    pub qty: QtyMicro,
    /// Unreleased estimated cost.
    pub provisional: Money,
}

/// One immutable cover fact and the corresponding new balance.
#[derive(Debug)]
pub struct ShortCover<K = AccountId> {
    /// Position after applying this receipt.
    pub remaining: ShortPosition<K>,
    /// Receipt layer providing actual cost.
    pub lot: StockId,
    /// Original root of the goods.
    pub root: StockId,
    /// Quantity, cost and reserve removed from the incoming layer.
    pub actual: Balance,
    /// Provisional cost released from the short.
    pub released: Money,
    /// Signed true-up for the original sale.
    pub delta: Money,
}

impl<K: Clone + Eq> LockedItem<K> {
    /// Issue once, valuing any uncovered quantity using the effective order/profile estimate.
    pub fn issue_with_shortage(
        &self,
        pool: &Pool<K>,
        method: Method,
        take: QtyMicro,
        posting: &Posting,
        sale_economic_date: BusinessDate,
        estimate: impl FnOnce(QtyMicro) -> Option<Money>,
    ) -> Result<(PostingPlan<K>, Option<ShortPosition<K>>), StockError> {
        let available = self.pool_total(pool, method)?.qty;
        if take <= available {
            return Ok((self.issue(pool, method, take, posting)?, None));
        }
        let qty = QtyMicro(take.0 - available.0);
        let provisional = estimate(qty).ok_or(StockError::Invalid("missing shortage estimate"))?;
        let provisional = Money::zero(pool.currency).checked_add(provisional)?;
        if provisional.minor < 0 {
            return Err(StockError::Invalid("invalid shortage estimate"));
        }
        let plan = if available.0 == 0 {
            PostingPlan {
                movements: vec![posting.movement(pool, QtyMicro(-take.0))],
                ..PostingPlan::default()
            }
        } else {
            let mut plan = self.issue(pool, method, available, posting)?;
            plan.movements[0].qty = QtyMicro(-take.0);
            plan
        };
        let short = ShortPosition {
            id: posting.id.clone(),
            basis: posting.basis.clone(),
            pool: pool.clone(),
            sale_economic_date,
            qty,
            provisional,
        };
        Ok((plan, Some(short)))
    }

    /// Plan a full physical receipt, leaving only uncovered receipt units available for issue.
    pub fn receive_covering(
        &self,
        pool: &Pool<K>,
        method: Method,
        receipt: Receipt,
        open: &[ShortPosition<K>],
    ) -> Result<(PostingPlan<K>, Vec<ShortCover<K>>), StockError> {
        let mut plan = self.receive(pool, method, receipt)?;
        let mut lot = plan.created[0].clone();
        let mut shorts: Vec<_> = open.iter().filter(|s| s.pool == *pool).collect();
        shorts.sort_by_key(|s| (s.sale_economic_date, &s.id));
        let mut seen = BTreeSet::new();
        let mut covers = Vec::new();
        for short in shorts {
            if short.qty.0 <= 0
                || short.provisional.minor < 0
                || short.provisional.currency != pool.currency
                || !seen.insert(&short.id)
            {
                return Err(StockError::Invalid("invalid open shortage"));
            }
            if lot.balance.qty.0 == 0 {
                break;
            }
            let take = lot.balance.qty.0.min(short.qty.0);
            let released = prorate(short.provisional, take, short.qty.0)?;
            let balance = &mut lot.balance;
            let actual = Balance {
                qty: QtyMicro(take),
                cost: prorate(balance.cost, take, balance.qty.0)?,
                reserve: prorate(balance.reserve, take, balance.qty.0)?,
            };
            balance.qty.0 -= take;
            balance.cost = balance.cost.checked_sub(actual.cost)?;
            balance.reserve = balance.reserve.checked_sub(actual.reserve)?;
            covers.push(ShortCover {
                remaining: ShortPosition {
                    qty: QtyMicro(short.qty.0 - take),
                    provisional: short.provisional.checked_sub(released)?,
                    ..short.clone()
                },
                lot: lot.id.clone(),
                root: lot.origin.root.clone(),
                actual,
                released,
                delta: actual.cost.checked_sub(released)?,
            });
        }
        if !covers.is_empty() {
            plan.updated.push(lot);
        }
        Ok((plan, covers))
    }
}
