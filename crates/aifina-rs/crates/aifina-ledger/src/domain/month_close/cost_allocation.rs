//! Pure domain calculators for Stages 5..7 (cost pool closing, Hamilton allocation, P&L result).

use aifina_core::{BusinessDate, CurrencyCode, Money, MoneyAllocation, ProblemDetails};
use std::collections::BTreeMap;

use super::inputs::{CostAllocationTarget, CostClosingInput};
use super::stages_ops::{bad, pe, rate_err, split_two};
use super::{CloseStage, PlannedCloseEntry};
use crate::domain::periods::statutory_policy::{MonthCloseAccountRoles, PinnedMonthClosePolicy};

/// Fallback hierarchy when monthly revenue base is zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllocationBaseKind {
    /// Monthly revenue base.
    Revenue,
    /// Direct labor fallback.
    DirectLabor,
    /// Direct materials fallback.
    DirectMaterials,
    /// Direct COGS write-off (`90.02.1`).
    DirectCogs,
}

/// Outcome of Stages 5..6 cost closing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostClosingPlan {
    /// Planned Stage 5..6 entries.
    pub entries: Vec<PlannedCloseEntry>,
    /// Selected distribution base for `25.01`.
    pub base_used: AllocationBaseKind,
    /// Per-target `25.01` BU shares.
    pub overhead_25_bu_shares: BTreeMap<String, i64>,
    /// Retained WIP on `20.01`.
    pub retained_wip_bu_minor: i64,
    /// Retained TZR on `44.01` (Art. 320).
    pub retained_tzr_bu_minor: i64,
}

/// Keyed Hamilton allocation with zero-revenue fallback chain (`Revenue -> Labor -> Materials -> DirectCogs`).
pub fn allocate_cost_pool_hamilton(
    pool: i64,
    cur: CurrencyCode,
    tgts: &[CostAllocationTarget],
) -> Result<(AllocationBaseKind, BTreeMap<String, Money>), ProblemDetails> {
    if pool == 0 {
        return Ok((AllocationBaseKind::DirectCogs, BTreeMap::new()));
    }
    let m = Money::new(pool, cur).map_err(rate_err)?;
    type WeightFn = fn(&CostAllocationTarget) -> i64;
    let bases: [(AllocationBaseKind, WeightFn); 3] = [
        (AllocationBaseKind::Revenue, |t| t.revenue_weight),
        (AllocationBaseKind::DirectLabor, |t| t.direct_labor_weight),
        (AllocationBaseKind::DirectMaterials, |t| {
            t.direct_material_weight
        }),
    ];
    for (kind, f) in bases {
        let mut w = Vec::with_capacity(tgts.len());
        let mut sum = 0i128;
        for t in tgts {
            let v = i128::from(f(t));
            if v < 0 {
                return Err(bad("weight < 0"));
            }
            sum += v;
            w.push((t.target_key.as_str(), v));
        }
        if sum > 0 {
            return Ok((
                kind,
                MoneyAllocation::allocate_keyed(m, &w).map_err(rate_err)?,
            ));
        }
    }
    Ok((AllocationBaseKind::DirectCogs, BTreeMap::new()))
}

/// Stages 5..6: cost pool closing (`29 -> 23 -> 25 -> 20 -> 90.02.1`, `26 -> 90.08.1`, `44 -> 90.07.1`).
pub fn plan_stage_5_6_cost_closing(
    c: &CostClosingInput,
    vat_bu: i64,
    vat_nu: i64,
    end: BusinessDate,
    pol: &PinnedMonthClosePolicy,
    cur: CurrencyCode,
) -> Result<CostClosingPlan, ProblemDetails> {
    let r = &pol.roles;
    let s5 = CloseStage::Stage5CostPools;
    let s6 = CloseStage::Stage6AdminSelling;
    let mut entries = Vec::new();
    if c.service_29_bu_minor > 0 || c.service_29_nu_minor > 0 {
        entries.push(pe(
            s5,
            r.code("auxiliary_pool")?,
            r.code("service_pool")?,
            c.service_29_bu_minor,
            c.service_29_nu_minor,
            cur,
        ));
    }
    let (p23b, p23n) = (
        c.auxiliary_23_bu_minor + c.service_29_bu_minor,
        c.auxiliary_23_nu_minor + c.service_29_nu_minor,
    );
    if p23b > 0 || p23n > 0 {
        entries.push(pe(
            s5,
            r.code("manufacturing_overhead")?,
            r.code("auxiliary_pool")?,
            p23b,
            p23n,
            cur,
        ));
    }
    let (p25b, p25n) = (c.overhead_25_bu_minor + p23b, c.overhead_25_nu_minor + p23n);
    let (base_used, b_sh) = allocate_cost_pool_hamilton(p25b, cur, &c.targets)?;
    let (_, n_sh) = allocate_cost_pool_hamilton(p25n, cur, &c.targets)?;
    let mut oh_shares = BTreeMap::new();
    let (mut t20b, mut t20n) = (c.direct_20_bu_minor, c.direct_20_nu_minor);
    if p25b > 0 || p25n > 0 {
        if base_used == AllocationBaseKind::DirectCogs {
            entries.push(pe(
                s5,
                r.code("cogs")?,
                r.code("manufacturing_overhead")?,
                p25b,
                p25n,
                cur,
            ));
        } else {
            let (mp, moh) = (
                r.code("main_production")?,
                r.code("manufacturing_overhead")?,
            );
            for t in &c.targets {
                let sb = b_sh.get(&t.target_key).map_or(0, |m| m.minor);
                let sn = n_sh.get(&t.target_key).map_or(0, |m| m.minor);
                if sb == 0 && sn == 0 {
                    continue;
                }
                oh_shares.insert(t.target_key.clone(), sb);
                t20b += sb;
                t20n += sn;
                entries.push(pe(s5, mp, moh, sb, sn, cur));
            }
        }
    }
    let avg_wip = if c.targets.is_empty() {
        0
    } else {
        c.targets.iter().map(|t| t.wip_retain_bps).sum::<i64>()
            / i64::try_from(c.targets.len()).unwrap_or(1)
    };
    let (wip_b, c20b) = split_two(t20b, cur, i128::from(avg_wip), i128::from(10_000 - avg_wip))?;
    let (_, c20n) = split_two(t20n, cur, i128::from(avg_wip), i128::from(10_000 - avg_wip))?;
    if c20b > 0 || c20n > 0 {
        entries.push(pe(
            s5,
            r.code("cogs")?,
            r.code("main_production")?,
            c20b,
            c20n,
            cur,
        ));
    }
    let (a26b, a26n) = (c.admin_26_bu_minor + vat_bu, c.admin_26_nu_minor + vat_nu);
    if a26b > 0 || a26n > 0 {
        let force = pol.direct_costing_enabled || end.inner() >= pol.force_period_cost_from.inner();
        let tgt = if force {
            r.code("admin_close")?
        } else {
            r.code("cogs")?
        };
        entries.push(pe(s6, tgt, r.code("admin_overhead")?, a26b, a26n, cur));
    }
    let sold = c
        .total_merchandise_base_minor
        .saturating_sub(c.unsold_inventory_minor);
    let (tzr_b, c44b) = split_two(
        c.selling_44_bu_minor,
        cur,
        i128::from(c.unsold_inventory_minor),
        i128::from(sold),
    )?;
    let (_, c44n) = split_two(
        c.selling_44_nu_minor,
        cur,
        i128::from(c.unsold_inventory_minor),
        i128::from(sold),
    )?;
    if c44b > 0 || c44n > 0 {
        entries.push(pe(
            s6,
            r.code("selling_close")?,
            r.code("selling_expense")?,
            c44b,
            c44n,
            cur,
        ));
    }
    Ok(CostClosingPlan {
        entries,
        base_used,
        overhead_25_bu_shares: oh_shares,
        retained_wip_bu_minor: wip_b,
        retained_tzr_bu_minor: tzr_b,
    })
}

/// Stage 7: monthly financial result (`90.09 / 91.09 <-> 99.01.1`).
pub fn plan_stage_7_financial_result(
    s_bu: i64,
    s_nu: i64,
    o_bu: i64,
    o_nu: i64,
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
) -> Result<Vec<PlannedCloseEntry>, ProblemDetails> {
    let mut out = Vec::new();
    let ps = r.code("profit_summary")?;
    for (hub, bu, nu) in [
        (r.code("sales_pnl_hub")?, s_bu, s_nu),
        (r.code("other_pnl_hub")?, o_bu, o_nu),
    ] {
        if bu == 0 && nu == 0 {
            continue;
        }
        let (dr, cr, ba, na) = if bu >= 0 {
            (hub, ps, bu, nu.max(0))
        } else {
            (ps, hub, bu.abs(), nu.min(0).abs())
        };
        out.push(pe(CloseStage::Stage7FinancialResult, dr, cr, ba, na, cur));
    }
    Ok(out)
}
