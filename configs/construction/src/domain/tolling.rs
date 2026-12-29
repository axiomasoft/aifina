//! Customer-supplied tolling inventory over `aifina-stock` and `OffBalanceBridge`.

use aifina_core::{
    CurrencyCode, Money, PrefixedUlid, ProblemDetails, QtyMicro, RationalRate, RoundingMode,
    StockId, apply_rational_rate,
};
use aifina_sdk::aifina_sdk_accounting::domain::coa::{LegInput, LegSide, OffBalanceBridge};
use aifina_stock::{Custody, LockedItem, Method, Pool, Posting, PostingPlan, Receipt, StockError};
use serde::{Deserialize, Serialize};

use super::{bad, err, me, money, same_cur};

/// RFC 9457 error code when contract close is blocked by open tolling quantities.
pub const ERR_TOLLING_BALANCE_OPEN: &str = "aifina.construction.tolling_balance_open";
/// RFC 9457 error code when tolling disposals exceed transferred quantity.
pub const ERR_TOLLING_QTY_EXCEEDED: &str = "aifina.construction.tolling_qty_exceeded";

fn serr(e: StockError) -> ProblemDetails {
    err(
        "aifina.construction.stock_error",
        e.status(),
        &e.to_string(),
        None,
    )
}
fn cust(p: &Pool, w: Custody) -> Result<(), ProblemDetails> {
    if p.position.custody == w {
        Ok(())
    } else {
        Err(bad("wrong custody"))
    }
}
fn cost_sum(p: &PostingPlan, c: CurrencyCode) -> Result<Money, ProblemDetails> {
    p.consumptions
        .iter()
        .try_fold(Money::zero(c), |a, x| a.checked_add(x.released.cost))
        .map_err(me)
}

/// Quantity reconciliation ledger enforcing `INV-M15-QTY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TollingQuantityPosition {
    /// Total transferred quantity.
    pub transferred_qty: QtyMicro,
    /// Consumed quantity per approved usage reports.
    pub consumed_qty: QtyMicro,
    /// Returned unused quantity.
    pub returned_qty: QtyMicro,
    /// Bought-out or compensated quantity.
    pub bought_out_qty: QtyMicro,
}

impl TollingQuantityPosition {
    /// Validates `0 <= consumed + returned + bought_out <= transferred`.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let qs = [
            self.transferred_qty,
            self.consumed_qty,
            self.returned_qty,
            self.bought_out_qty,
        ];
        if qs.iter().any(|q| q.0 < 0) {
            return Err(bad("negative tolling qty"));
        }
        let s = self.consumed_qty.0 + self.returned_qty.0 + self.bought_out_qty.0;
        if s > self.transferred_qty.0 {
            let h = Some("Keep settled <= transferred.");
            return Err(err(
                ERR_TOLLING_QTY_EXCEEDED,
                422,
                "settled > transferred",
                h,
            ));
        }
        Ok(())
    }

    /// Close gate (`INV-M15-QTY`): blocks close while unsettled quantity != 0.
    pub fn ensure_contract_closable(&self) -> Result<(), ProblemDetails> {
        self.validate()?;
        let rem = self.transferred_qty.0
            - self.consumed_qty.0
            - self.returned_qty.0
            - self.bought_out_qty.0;
        if rem != 0 {
            let h = Some("Settle tolling materials before close.");
            return Err(err(
                ERR_TOLLING_BALANCE_OPEN,
                409,
                &format!("INV-M15-QTY: open {rem}"),
                h,
            ));
        }
        Ok(())
    }
}

/// Stock plan paired with strictly off-balance (`I1b`) legs.
#[derive(Debug)]
pub struct OffBalanceTollingPlan {
    /// Physical stock plan on `CustomerMaterialsOffBalance`.
    pub stock: PostingPlan,
    /// Two balanced off-balance legs (`I1b`).
    pub off_balance_legs: [LegInput; 2],
}

/// Atomic single-class pair for `M15_BOUGHT_OUT` (off-balance disposal + own receipt).
#[derive(Debug)]
pub struct TollingBuyoutPlan {
    /// Off-balance disposal plan.
    pub off_balance_disposal: OffBalanceTollingPlan,
    /// On-balance own stock receipt (`Custody::Own`).
    pub own_receipt: PostingPlan,
    /// Input VAT and gross supplier payable `(vat, gross)`.
    pub vat_and_gross: (Money, Money),
}

/// Contractor receives customer-supplied materials onto off-balance storage (`I1b`).
pub fn receive_customer_materials(
    lk: &LockedItem,
    pool: &Pool,
    m: Method,
    r: Receipt,
    acc: (PrefixedUlid, PrefixedUlid),
) -> Result<OffBalanceTollingPlan, ProblemDetails> {
    cust(pool, Custody::CustomerMaterialsOffBalance)?;
    let val = r.balance.cost;
    let stock = lk.receive(pool, m, r).map_err(serr)?;
    let legs = OffBalanceBridge::build_single_off_balance_legs(acc.0, acc.1, LegSide::Debit, val)?;
    Ok(OffBalanceTollingPlan {
        stock,
        off_balance_legs: legs,
    })
}

/// Contractor transfers customer-supplied materials from storage to site (`I1b`).
pub fn issue_customer_materials_to_site(
    lk: &LockedItem,
    p: (&Pool, &Pool),
    mv: (Method, QtyMicro, &Posting, PrefixedUlid),
    cid: impl FnMut() -> StockId,
    acc: (PrefixedUlid, PrefixedUlid),
) -> Result<OffBalanceTollingPlan, ProblemDetails> {
    cust(p.0, Custody::CustomerMaterialsOffBalance)?;
    cust(p.1, Custody::CustomerMaterialsOffBalance)?;
    let stock = lk.transfer(p, mv.0, mv.1, mv.2, mv.3, cid).map_err(serr)?;
    let val = cost_sum(&stock, p.0.currency)?;
    let legs = OffBalanceBridge::build_internal_off_balance_transfer_legs(acc.0, acc.1, val)?;
    Ok(OffBalanceTollingPlan {
        stock,
        off_balance_legs: legs,
    })
}

/// Contractor writes off consumed/returned customer-supplied materials off-balance (`I1b`).
pub fn dispose_customer_materials(
    lk: &LockedItem,
    pool: &Pool,
    mv: (Method, QtyMicro, &Posting),
    acc: (PrefixedUlid, PrefixedUlid),
) -> Result<OffBalanceTollingPlan, ProblemDetails> {
    cust(pool, Custody::CustomerMaterialsOffBalance)?;
    let stock = lk.issue(pool, mv.0, mv.1, mv.2).map_err(serr)?;
    let val = cost_sum(&stock, pool.currency)?;
    let legs = OffBalanceBridge::build_single_off_balance_legs(acc.0, acc.1, LegSide::Credit, val)?;
    Ok(OffBalanceTollingPlan {
        stock,
        off_balance_legs: legs,
    })
}

/// Plans `M15_BOUGHT_OUT`: off-balance disposal + own receipt + input VAT.
pub fn plan_tolling_buyout(
    lk: &LockedItem,
    p: (&Pool, &Pool),
    m: Method,
    docs: (&Posting, Receipt),
    acc: (PrefixedUlid, PrefixedUlid),
    vat: (RationalRate, RoundingMode),
) -> Result<TollingBuyoutPlan, ProblemDetails> {
    cust(p.1, Custody::Own)?;
    same_cur(p.0.currency, &[docs.1.balance.cost])?;
    let (take, net) = (docs.1.balance.qty, docs.1.balance.cost);
    let ob = dispose_customer_materials(lk, p.0, (m, take, docs.0), acc)?;
    let own_receipt = lk.receive(p.1, m, docs.1).map_err(serr)?;
    let v = money(
        apply_rational_rate(net.minor, vat.0, vat.1).map_err(me)?,
        net.currency,
    )?;
    let gross = net.checked_add(v).map_err(me)?;
    Ok(TollingBuyoutPlan {
        off_balance_disposal: ob,
        own_receipt,
        vat_and_gross: (v, gross),
    })
}

/// Plans `M15_OVERRUN_COMPENSATED`: off-balance disposal plus non-VAT damage compensation.
pub fn plan_tolling_overrun_compensation(
    lk: &LockedItem,
    pool: &Pool,
    mv: (Method, QtyMicro, &Posting),
    acc: (PrefixedUlid, PrefixedUlid),
    comp: Money,
) -> Result<(OffBalanceTollingPlan, Money, bool), ProblemDetails> {
    same_cur(pool.currency, &[comp])?;
    if comp.minor <= 0 {
        return Err(bad("comp <= 0"));
    }
    let ob = dispose_customer_materials(lk, pool, mv, acc)?;
    Ok((ob, comp, false))
}

/// Customer transfers own materials (`Own -> InTransitAgent`) preserving `Lineage` with zero VAT.
pub fn transfer_own_materials_to_contractor(
    lk: &LockedItem,
    p: (&Pool, &Pool),
    mv: (Method, QtyMicro, &Posting, PrefixedUlid),
    cid: impl FnMut() -> StockId,
) -> Result<PostingPlan, ProblemDetails> {
    cust(p.0, Custody::Own)?;
    cust(p.1, Custody::InTransitAgent)?;
    lk.transfer(p, mv.0, mv.1, mv.2, mv.3, cid).map_err(serr)
}

/// Customer writes off transferred materials (`InTransitAgent`) upon approved usage report.
pub fn write_off_transferred_materials(
    lk: &LockedItem,
    pool: &Pool,
    mv: (Method, QtyMicro, &Posting),
) -> Result<PostingPlan, ProblemDetails> {
    cust(pool, Custody::InTransitAgent)?;
    lk.issue(pool, mv.0, mv.1, mv.2).map_err(serr)
}
