//! Pure domain calculators for Stages 5..7 (cost pool closing, Hamilton allocation, P&L result).

use aifina_core::{BusinessDate, CurrencyCode, Money, MoneyAllocation, ProblemDetails};
use std::collections::BTreeMap;

use super::inputs::{CostAllocationTarget, CostClosingInput};
use super::stages_ops::{bad, pe, push_signed_bu_nu, rate_err, split_two};
use super::{CloseStage, PlannedCloseEntry, sum_minor};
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
    /// Retained WIP on `20.01` (BU).
    pub retained_wip_bu_minor: i64,
    /// Retained WIP on `20.01` (NU).
    pub retained_wip_nu_minor: i64,
    /// Per-target retained WIP on `20.01` (BU).
    pub retained_wip_by_target_bu: BTreeMap<String, i64>,
    /// Retained TZR on `44.01` (Art. 320).
    pub retained_tzr_bu_minor: i64,
}

/// Keyed Hamilton allocation with zero-revenue fallback chain (`Revenue -> Labor -> Materials -> DirectCogs`).
pub fn allocate_cost_pool_hamilton(
    pool: i64,
    cur: CurrencyCode,
    tgts: &[CostAllocationTarget],
) -> Result<(AllocationBaseKind, BTreeMap<String, Money>), ProblemDetails> {
    let basis = AllocationBasis::resolve(tgts)?;
    Ok((basis.kind, basis.allocate(pool, cur)?))
}

struct AllocationBasis<'a> {
    kind: AllocationBaseKind,
    weights: Vec<(&'a str, i128)>,
}

impl<'a> AllocationBasis<'a> {
    fn resolve(targets: &'a [CostAllocationTarget]) -> Result<Self, ProblemDetails> {
        type Weight = fn(&CostAllocationTarget) -> i64;
        let bases: [(AllocationBaseKind, Weight); 3] = [
            (AllocationBaseKind::Revenue, |t| t.revenue_weight),
            (AllocationBaseKind::DirectLabor, |t| t.direct_labor_weight),
            (AllocationBaseKind::DirectMaterials, |t| {
                t.direct_material_weight
            }),
        ];
        for (kind, weight) in bases {
            let weights: Vec<_> = targets
                .iter()
                .map(|t| (t.target_key.as_str(), i128::from(weight(t))))
                .collect();
            if weights.iter().any(|(_, n)| *n < 0) {
                return Err(bad("weight < 0"));
            }
            if weights.iter().any(|(_, n)| *n > 0) {
                return Ok(Self { kind, weights });
            }
        }
        Ok(Self {
            kind: AllocationBaseKind::DirectCogs,
            weights: Vec::new(),
        })
    }

    fn allocate(
        &self,
        minor: i64,
        currency: CurrencyCode,
    ) -> Result<BTreeMap<String, Money>, ProblemDetails> {
        if minor == 0 || self.weights.is_empty() {
            return Ok(BTreeMap::new());
        }
        MoneyAllocation::allocate_keyed(
            Money::new(minor, currency).map_err(rate_err)?,
            &self.weights,
        )
        .map_err(rate_err)
    }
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
        sum_minor([c.auxiliary_23_bu_minor, c.service_29_bu_minor])?,
        sum_minor([c.auxiliary_23_nu_minor, c.service_29_nu_minor])?,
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
    for t in &c.targets {
        if !(0..=10_000).contains(&t.wip_retain_bps)
            || t.direct_20_bu_minor < 0
            || t.direct_20_nu_minor < 0
        {
            return Err(bad("invalid target wip_retain_bps or direct_20"));
        }
    }
    let (p25b, p25n) = (
        sum_minor([c.overhead_25_bu_minor, p23b])?,
        sum_minor([c.overhead_25_nu_minor, p23n])?,
    );
    let basis = AllocationBasis::resolve(&c.targets)?;
    let base_used = basis.kind;
    let b_sh = basis.allocate(p25b, cur)?;
    let n_sh = basis.allocate(p25n, cur)?;
    let mut oh_shares = BTreeMap::new();
    let mut wip_by_tgt = BTreeMap::new();
    let (mut wip_b_sum, mut wip_n_sum) = (0i64, 0i64);
    let (mp, moh, cogs) = (
        r.code("main_production")?,
        r.code("manufacturing_overhead")?,
        r.code("cogs")?,
    );

    if p25b > 0 || p25n > 0 {
        if base_used == AllocationBaseKind::DirectCogs {
            entries.push(pe(s5, cogs, moh, p25b, p25n, cur));
        } else {
            for t in &c.targets {
                let sb = b_sh.get(&t.target_key).map_or(0, |m| m.minor);
                let sn = n_sh.get(&t.target_key).map_or(0, |m| m.minor);
                if sb == 0 && sn == 0 {
                    continue;
                }
                oh_shares.insert(t.target_key.clone(), sb);
                entries.push(PlannedCloseEntry::new(
                    s5,
                    mp,
                    moh,
                    sb,
                    sn,
                    cur,
                    Some(t.target_key.clone()),
                    format!("Stage5 25->20 [{}]", t.target_key),
                ));
            }
        }
    }

    // Apply each order's WIP retention independently to its own allocated BU & NU costs before summing.
    let explicit_dir_b: i64 = sum_minor(c.targets.iter().map(|t| t.direct_20_bu_minor))?;
    let explicit_dir_n: i64 = sum_minor(c.targets.iter().map(|t| t.direct_20_nu_minor))?;
    if explicit_dir_b > c.direct_20_bu_minor || explicit_dir_n > c.direct_20_nu_minor {
        return Err(bad("target direct_20 exceeds ledger 20 balance"));
    }
    let rem_dir_b = c.direct_20_bu_minor - explicit_dir_b;
    let rem_dir_n = c.direct_20_nu_minor - explicit_dir_n;
    let dir_b_sh = basis.allocate(rem_dir_b, cur)?;
    let dir_n_sh = basis.allocate(rem_dir_n, cur)?;
    for t in &c.targets {
        let ob = sum_minor([
            t.direct_20_bu_minor,
            b_sh.get(&t.target_key).map_or(0, |m| m.minor),
            dir_b_sh.get(&t.target_key).map_or(0, |m| m.minor),
        ])?;
        let on = sum_minor([
            t.direct_20_nu_minor,
            n_sh.get(&t.target_key).map_or(0, |m| m.minor),
            dir_n_sh.get(&t.target_key).map_or(0, |m| m.minor),
        ])?;
        if ob == 0 && on == 0 {
            continue;
        }
        let keep = i128::from(t.wip_retain_bps);
        let close = i128::from(10_000 - t.wip_retain_bps);
        let (wb, cb) = split_two(ob, cur, keep, close)?;
        let (wn, cn) = split_two(on, cur, keep, close)?;
        wip_b_sum = sum_minor([wip_b_sum, wb])?;
        wip_n_sum = sum_minor([wip_n_sum, wn])?;
        if wb > 0 {
            wip_by_tgt.insert(t.target_key.clone(), wb);
        }
        if cb > 0 || cn > 0 {
            let diff = (cb != cn).then_some("TEMP_CARRYING_DIFF");
            entries.push(
                PlannedCloseEntry::new(
                    s5,
                    cogs,
                    mp,
                    cb,
                    cn,
                    cur,
                    Some(t.target_key.clone()),
                    format!("Stage5 20->90.02 [{}]", t.target_key),
                )
                .with_tax(Some("pnl_99"), diff),
            );
        }
    }
    if base_used == AllocationBaseKind::DirectCogs && (rem_dir_b > 0 || rem_dir_n > 0) {
        let diff = (rem_dir_b != rem_dir_n).then_some("TEMP_CARRYING_DIFF");
        entries.push(pe(s5, cogs, mp, rem_dir_b, rem_dir_n, cur).with_tax(Some("pnl_99"), diff));
    }

    let (a26b, a26n) = (
        sum_minor([c.admin_26_bu_minor, vat_bu])?,
        sum_minor([c.admin_26_nu_minor, vat_nu])?,
    );
    if a26b > 0 || a26n > 0 {
        let force = pol.direct_costing_enabled || end.inner() >= pol.force_period_cost_from.inner();
        let tgt = if force { r.code("admin_close")? } else { cogs };
        let a26_code = r.code("admin_overhead")?;
        if c.admin_26_diff_buckets.is_empty() {
            entries.push(pe(s6, tgt, a26_code, a26b, a26n, cur));
        } else {
            let (mut rem_b, mut rem_n) = (a26b, a26n);
            for bk in &c.admin_26_diff_buckets {
                let bb = bk.bu_minor.min(rem_b).max(0);
                let bn = bk.nu_minor.min(rem_n).max(0);
                if bb == 0 && bn == 0 {
                    continue;
                }
                rem_b -= bb;
                rem_n -= bn;
                entries.push(
                    pe(s6, tgt, a26_code, bb, bn, cur)
                        .with_tax(Some("pnl_99"), bk.tax_diff_code.as_deref()),
                );
            }
            if rem_b > 0 || rem_n > 0 {
                entries.push(pe(s6, tgt, a26_code, rem_b, rem_n, cur));
            }
        }
    }
    let sold = c
        .total_merchandise_base_minor
        .checked_sub(c.unsold_inventory_minor)
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.ledger.amount_overflow",
                "sold merchandise base underflow/overflow",
            )
            .with_status(422)
        })?;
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
        retained_wip_bu_minor: wip_b_sum,
        retained_wip_nu_minor: wip_n_sum,
        retained_wip_by_target_bu: wip_by_tgt,
        retained_tzr_bu_minor: tzr_b,
    })
}

/// Stage 7: monthly financial result (`90.09 / 91.09 <-> 99.01.1`), planning BU and NU
/// directions independently so opposite-sign book/tax movements never lose a leg.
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
        push_signed_bu_nu(
            &mut out,
            CloseStage::Stage7FinancialResult,
            (hub, ps),
            (ps, hub),
            bu,
            nu,
            cur,
            None,
            None,
        )?;
    }
    Ok(out)
}
