//! Long-term contract progress (`COST_TO_COST`), expected-loss provision, and machinery allocation.

use std::collections::BTreeMap;

use aifina_core::{
    CurrencyCode, Money, MoneyAllocation, PlannedTargetDelta, ProblemDetails, RationalRate,
    RoundingMode, TargetBucket, apply_rational_rate, div_rounded,
};
use serde::{Deserialize, Serialize};

use super::{bad, me, money, same_cur};

/// Bitemporal contract estimate revision (`expected_total_cost > 0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EstimateRevision {
    /// Effective period (`YYYY-MM`).
    pub effective_period: String,
    /// Net contract price (`>= 0`).
    pub contract_price_net: Money,
    /// Estimated total contract cost (`> 0`).
    pub expected_total_cost: Money,
}

impl EstimateRevision {
    /// Validates currency consistency and `expected_total_cost > 0`.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        same_cur(
            self.contract_price_net.currency,
            &[self.expected_total_cost],
        )?;
        let ok = !self.effective_period.trim().is_empty()
            && self.contract_price_net.minor >= 0
            && self.expected_total_cost.minor > 0;
        if ok {
            Ok(())
        } else {
            Err(bad("invalid estimate revision"))
        }
    }
}

/// Selects the latest estimate revision with `effective_period <= period`.
pub fn select_estimate_revision<'a>(
    revs: &'a [EstimateRevision],
    period: &str,
) -> Result<&'a EstimateRevision, ProblemDetails> {
    let rev = revs
        .iter()
        .filter(|r| r.effective_period.as_str() <= period)
        .max_by(|a, b| a.effective_period.cmp(&b.effective_period))
        .ok_or_else(|| bad(format!("no revision for `{period}`")))?;
    rev.validate()?;
    Ok(rev)
}

/// Cost classification governing `COST_TO_COST` eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CostKind {
    /// Incurred direct contract cost (included).
    DirectContractCost,
    /// Uninstalled site materials (excluded).
    UnlaidSiteInventory,
    /// Subcontractor prepayments (excluded).
    SubcontractorAdvance,
    /// Customer-supplied off-balance materials (excluded).
    CustomerSuppliedOffBalance,
}

/// Sums only [`CostKind::DirectContractCost`] lines.
pub fn eligible_incurred_cost(
    lines: &[(CostKind, Money)],
    cur: CurrencyCode,
) -> Result<Money, ProblemDetails> {
    let mut sum = Money::zero(cur);
    for &(kind, amt) in lines {
        same_cur(cur, &[amt])?;
        if amt.minor < 0 {
            return Err(bad("cost < 0"));
        }
        if kind == CostKind::DirectContractCost {
            sum = sum.checked_add(amt).map_err(me)?;
        }
    }
    Ok(sum)
}

/// Expected-loss provision without double counting: `max(0, max(0, b - r) - max(0, realized))`.
pub fn expected_loss_provision(
    net: Money,
    cost: Money,
    realized: Money,
) -> Result<Money, ProblemDetails> {
    same_cur(net.currency, &[cost, realized])?;
    let loss = cost
        .minor
        .checked_sub(net.minor)
        .ok_or_else(|| bad("overflow"))?
        .max(0);
    money(
        loss.saturating_sub(realized.minor.max(0)).max(0),
        net.currency,
    )
}

/// Closing progress balances (`unbilled_asset`, `overbilled_liability`, `deferred_vat`, `loss_provision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressBalances {
    /// Gross unbilled revenue asset.
    pub unbilled_asset: Money,
    /// Overbilled contract liability.
    pub overbilled_liability: Money,
    /// Deferred VAT on unbilled revenue.
    pub deferred_vat: Money,
    /// Expected-loss provision.
    pub loss_provision: Money,
}

impl ProgressBalances {
    /// All-zero balances in `cur`.
    #[must_use]
    pub const fn zero(cur: CurrencyCode) -> Self {
        let z = Money::zero(cur);
        Self {
            unbilled_asset: z,
            overbilled_liability: z,
            deferred_vat: z,
            loss_provision: z,
        }
    }
}

/// Cumulative targets and non-drifting deltas produced by [`plan_progress`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressPlan {
    /// Completion ratio in basis points (`0..=10000`).
    pub completion_bps: i64,
    /// Cumulative net revenue earned (`COST_TO_COST`).
    pub cumulative_revenue_net: Money,
    /// Target net unbilled revenue (`max(0, cum_rev - billed)`).
    pub unbilled_net: Money,
    /// Closing targets.
    pub targets: ProgressBalances,
    /// Non-zero deltas `[unbilled_asset, overbilled_liability, deferred_vat, loss_provision]`.
    pub deltas: [Option<PlannedTargetDelta>; 4],
}

fn delta(k: &str, tgt: Money, cur: Money) -> Result<Option<PlannedTargetDelta>, ProblemDetails> {
    let b = [TargetBucket {
        key_id: k,
        current_balance: cur,
        weight: 1,
    }];
    let xs = MoneyAllocation::plan_cumulative_aggregate(tgt, &b).map_err(|e| bad(e.to_string()))?;
    Ok(xs.into_iter().next())
}

/// Plans cumulative contract progress targets and deltas via [`MoneyAllocation::plan_cumulative_aggregate`].
pub fn plan_progress(
    key: &str,
    rev: &EstimateRevision,
    incurred: Money,
    billed: Money,
    prior: ProgressBalances,
    vat: (RationalRate, RoundingMode),
) -> Result<ProgressPlan, ProblemDetails> {
    rev.validate()?;
    let cur = rev.contract_price_net.currency;
    let ms = [
        incurred,
        billed,
        prior.unbilled_asset,
        prior.overbilled_liability,
        prior.deferred_vat,
        prior.loss_provision,
    ];
    same_cur(cur, &ms)?;
    if ms.iter().any(|m| m.minor < 0) || vat.0.num() < 0 {
        return Err(bad("negative progress input"));
    }
    let (r, b, c) = (
        rev.contract_price_net.minor,
        rev.expected_total_cost.minor,
        incurred.minor,
    );
    let raw = div_rounded(i128::from(r) * i128::from(c), i128::from(b), vat.1).map_err(me)?;
    let cum_rev = i64::try_from(raw).map_err(|_| bad("overflow"))?.min(r);
    let bps_r = div_rounded(i128::from(c) * 10_000, i128::from(b), vat.1).map_err(me)?;
    let completion_bps = i64::try_from(bps_r)
        .map_err(|_| bad("overflow"))?
        .clamp(0, 10_000);
    let pos = cum_rev
        .checked_sub(billed.minor)
        .ok_or_else(|| bad("overflow"))?;
    let (unb_n, over_m) = if pos >= 0 { (pos, 0) } else { (0, -pos) };
    let vat_m = if unb_n > 0 {
        apply_rational_rate(unb_n, vat.0, vat.1).map_err(me)?
    } else {
        0
    };
    let unb_a = money(
        unb_n.checked_add(vat_m).ok_or_else(|| bad("overflow"))?,
        cur,
    )?;
    let (over_l, def_v) = (money(over_m, cur)?, money(vat_m, cur)?);
    let realized = money(c.saturating_sub(cum_rev).max(0), cur)?;
    let loss_p =
        expected_loss_provision(rev.contract_price_net, rev.expected_total_cost, realized)?;
    let deltas = [
        delta(&format!("{key}:u"), unb_a, prior.unbilled_asset)?,
        delta(&format!("{key}:o"), over_l, prior.overbilled_liability)?,
        delta(&format!("{key}:v"), def_v, prior.deferred_vat)?,
        delta(&format!("{key}:l"), loss_p, prior.loss_provision)?,
    ];
    let targets = ProgressBalances {
        unbilled_asset: unb_a,
        overbilled_liability: over_l,
        deferred_vat: def_v,
        loss_provision: loss_p,
    };
    Ok(ProgressPlan {
        completion_bps,
        cumulative_revenue_net: money(cum_rev, cur)?,
        unbilled_net: money(unb_n, cur)?,
        targets,
        deltas,
    })
}

/// Allocates a machinery cost pool across `(object_key, machine_hours_milli)` with zero leftover units.
pub fn allocate_machinery_pool(
    pool: Money,
    logs: &[(&str, i64)],
) -> Result<BTreeMap<String, Money>, ProblemDetails> {
    if pool.minor < 0 || logs.is_empty() {
        return Err(bad("invalid machinery pool"));
    }
    let mut agg: BTreeMap<&str, i128> = BTreeMap::new();
    for &(key, hrs) in logs {
        if key.trim().is_empty() || hrs <= 0 {
            return Err(bad("invalid machinery log"));
        }
        let s = agg.entry(key).or_insert(0);
        *s = s
            .checked_add(i128::from(hrs))
            .ok_or_else(|| bad("overflow"))?;
    }
    let buckets: Vec<_> = agg.into_iter().collect();
    MoneyAllocation::allocate_keyed(pool, &buckets).map_err(|e| bad(e.to_string()))
}
