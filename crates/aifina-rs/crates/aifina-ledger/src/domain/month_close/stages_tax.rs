//! Pure domain calculators for Stages 6V (Art. 170 VAT), 8 (Current Profit Tax), and 11 (Reformation).

use aifina_core::{
    CurrencyCode, Money, MoneyAllocation, ProblemDetails, RationalRate, apply_rational_rate,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::inputs::Vat170Input;
use super::stages_ops::{bad, pe, rate_err};
use super::{CloseStage, PlannedCloseEntry, abs_minor, month_close_err, sub_minor, sum_minor};
use crate::domain::periods::statutory_policy::{MonthCloseAccountRoles, PinnedMonthClosePolicy};

/// WORM quarterly VAT 170 proportion snapshot (`tax_vat_170_proportion_snap`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vat170ProportionSnapshot {
    /// Quarter key (`YYYY-Q1..Q4`).
    pub vat_period: String,
    /// Quarterly taxable revenue.
    pub taxable_revenue_minor: i64,
    /// Quarterly exempt revenue (Art. 149).
    pub exempt_revenue_149_minor: i64,
    /// Direct exempt costs.
    pub direct_exempt_cost_minor: i64,
    /// Allocated OHR for exempt ops.
    pub allocated_ohr_exempt_minor: i64,
    /// Total aggregate quarterly costs.
    pub total_aggregate_cost_minor: i64,
    /// Exempt cost share in ppm (`0..=1_000_000`).
    pub exempt_cost_share_ppm: i64,
    /// Exact rational 5% de-minimis outcome.
    pub barrier_5pct_passed: bool,
    /// Shared mixed input VAT pool.
    pub mixed_pool_vat_19_minor: i64,
    /// Deductible share routed to `68.02`.
    pub deductible_6802_minor: i64,
    /// Non-deductible share capitalized into cost pool.
    pub capitalized_cost_minor: i64,
}

/// Outcome of Stage 6V VAT 170 calculation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vat170Plan {
    /// WORM snapshot.
    pub snapshot: Vat170ProportionSnapshot,
    /// Planned entries (`19.04 -> 68.02` / `26`).
    pub entries: Vec<PlannedCloseEntry>,
    /// Total non-deductible VAT entering Stage 6 cost closing once.
    pub total_non_deductible_cost_minor: i64,
}

/// Outcome of Stage 8 YTD current profit tax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentProfitTaxPlan {
    /// Period incremental current profit tax.
    pub period_current_tax_minor: i64,
    /// Federal budget share.
    pub period_fb_minor: i64,
    /// Regional budget share.
    pub period_rb_minor: i64,
    /// Independently rounded terms count `k` (`0` or `1`).
    pub rounded_terms_k: i32,
    /// Planned entries (`99.02.Т -> 68.04.1` or `99.01.2 -> 68.12`).
    pub entries: Vec<PlannedCloseEntry>,
}

/// Outcome of Stage 11 December year-end reformation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YearReformationPlan {
    /// Ordered reformation postings (`year_reformation`).
    pub entries: Vec<PlannedCloseEntry>,
    /// Net annual profit (`> 0`) or loss (`< 0`).
    pub net_annual_result_minor: i64,
    /// Post-reformation balances (all `90.*`, `91.*`, `99.*` equal `0`).
    pub closing_balances_after: BTreeMap<String, i64>,
}

/// Exact rational sum `a + b` reduced by GCD.
pub fn combine_rates(a: RationalRate, b: RationalRate) -> Result<RationalRate, ProblemDetails> {
    let num = i128::from(a.num()) * i128::from(b.den()) + i128::from(b.num()) * i128::from(a.den());
    let den = i128::from(a.den()) * i128::from(b.den());
    let (mut x, mut y) = (num.abs(), den.abs());
    while y != 0 {
        let r = x % y;
        x = y;
        y = r;
    }
    let g = if x == 0 { 1 } else { x };
    let rn = i64::try_from(num / g).map_err(rate_err)?;
    let rd = i64::try_from(den / g).map_err(rate_err)?;
    RationalRate::new(rn, rd).map_err(rate_err)
}

/// Resolves period Stage 6V VAT 170 execution: non-quarter-end months return `Ok(None)`,
/// while quarter-end months require an explicit [`Vat170Input`] (rejecting `None` and
/// preserving an explicit all-zero schedule for an inactive quarter).
pub fn resolve_period_vat_170_plan(
    period: &str,
    vat_170: Option<&Vat170Input>,
    pol: &PinnedMonthClosePolicy,
    cur: CurrencyCode,
) -> Result<Option<Vat170Plan>, ProblemDetails> {
    if !super::is_quarter_end_period(period) {
        return Ok(None);
    }
    let vi = vat_170.ok_or_else(|| {
        month_close_err(
            "aifina.ledger.missing_vat170_schedule",
            format!("ERR_MISSING_VAT170_SCHEDULE: quarter-end {period} requires explicit vat170"),
            422,
        )
    })?;
    plan_stage_6v_vat_proportion(&super::quarter_for_period(period)?, vi, pol, cur).map(Some)
}

/// Stage 6V: quarterly Art. 170 separate-VAT proportion and exact 5% barrier.
pub fn plan_stage_6v_vat_proportion(
    qtr: &str,
    v: &Vat170Input,
    pol: &PinnedMonthClosePolicy,
    cur: CurrencyCode,
) -> Result<Vat170Plan, ProblemDetails> {
    let all = [
        v.taxable_only_vat_minor,
        v.exempt_only_vat_minor,
        v.mixed_pool_vat_minor,
        v.taxable_revenue_minor,
        v.exempt_revenue_minor,
        v.direct_exempt_cost_minor,
        v.allocated_ohr_exempt_minor,
        v.total_aggregate_cost_minor,
    ];
    if all.iter().any(|&x| x < 0) {
        return Err(bad("Stage 6V < 0"));
    }
    let ex = i128::from(v.direct_exempt_cost_minor) + i128::from(v.allocated_ohr_exempt_minor);
    let tot = i128::from(v.total_aggregate_cost_minor);
    if ex > tot {
        return Err(bad("exempt > total"));
    }
    let thr = pol.vat_barrier_threshold;
    let pass = if tot == 0 {
        if v.mixed_pool_vat_minor > 0
            && (!pol.vat_fallbacks.revenue_proportion
                || v.zero_cost_policy_basis.as_deref() != Some("POLICY_REVENUE_PROPORTION"))
        {
            return Err(month_close_err(
                "aifina.ledger.vat170_missing_base",
                "ERR_VAT170_MISSING_BASE: missing total_aggregate_cost_minor for nonzero mixed VAT pool",
                422,
            ));
        }
        false
    } else {
        pol.vat_5pct_rule_enabled && ex * i128::from(thr.den()) <= tot * i128::from(thr.num())
    };
    let ppm = if tot == 0 {
        0
    } else {
        i64::try_from((ex * 1_000_000) / tot).map_err(rate_err)?
    };
    let (ded, cap) = if v.mixed_pool_vat_minor == 0 {
        (0, 0)
    } else if pass {
        (v.mixed_pool_vat_minor, 0)
    } else {
        let (tr, er) = (
            i128::from(v.taxable_revenue_minor),
            i128::from(v.exempt_revenue_minor),
        );
        if tr + er == 0 {
            if !pol.vat_fallbacks.capitalize_without_revenue
                || v.zero_revenue_policy_basis.as_deref() != Some("POLICY_CAPITALIZE")
            {
                return Err(month_close_err(
                    "aifina.ledger.vat170_missing_base",
                    "ERR_VAT170_MISSING_BASE",
                    422,
                ));
            }
            (0, v.mixed_pool_vat_minor)
        } else {
            let m = Money::new(v.mixed_pool_vat_minor, cur).map_err(rate_err)?;
            let s = MoneyAllocation::allocate_keyed(m, &[("cap", er), ("ded", tr)])
                .map_err(rate_err)?;
            (s["ded"].minor, s["cap"].minor)
        }
    };
    let (tot_ded, tot_cap) = (
        sum_minor([v.taxable_only_vat_minor, ded])?,
        sum_minor([v.exempt_only_vat_minor, cap])?,
    );
    let mut entries = Vec::new();
    let s6v = CloseStage::Stage6vVatProportion;
    let pool = pol.roles.code("vat_input_pool")?;
    if tot_ded > 0 {
        entries.push(pe(
            s6v,
            pol.roles.code("vat_payable")?,
            pool,
            tot_ded,
            0,
            cur,
        ));
    }
    if tot_cap > 0 {
        entries.push(pe(
            s6v,
            pol.roles.code("admin_overhead")?,
            pool,
            tot_cap,
            tot_cap,
            cur,
        ));
    }
    Ok(Vat170Plan {
        snapshot: Vat170ProportionSnapshot {
            vat_period: qtr.to_owned(),
            taxable_revenue_minor: v.taxable_revenue_minor,
            exempt_revenue_149_minor: v.exempt_revenue_minor,
            direct_exempt_cost_minor: v.direct_exempt_cost_minor,
            allocated_ohr_exempt_minor: v.allocated_ohr_exempt_minor,
            total_aggregate_cost_minor: v.total_aggregate_cost_minor,
            exempt_cost_share_ppm: ppm,
            barrier_5pct_passed: pass,
            mixed_pool_vat_19_minor: v.mixed_pool_vat_minor,
            deductible_6802_minor: ded,
            capitalized_cost_minor: cap,
        },
        entries,
        total_non_deductible_cost_minor: tot_cap,
    })
}

/// Stage 8: YTD current profit tax (Art. 283 loss cap, aggregate-first rounding, Hamilton FB/RB split).
pub fn plan_stage_8_current_tax(
    prior_base: i64,
    ebt_nu: i64,
    prior_tax: i64,
    avail_loss: i64,
    pol: &PinnedMonthClosePolicy,
    cur: CurrencyCode,
) -> Result<CurrentProfitTaxPlan, ProblemDetails> {
    if avail_loss < 0 {
        return Err(bad("loss < 0"));
    }
    let comb = combine_rates(pol.profit_tax_fb_rate, pol.profit_tax_rb_rate)?;
    let ytd_pos = sum_minor([prior_base, ebt_nu])?.max(0);
    let ytd_base = if !pol.special_tax_regime && ytd_pos > 0 {
        let cap = apply_rational_rate(
            ytd_pos,
            pol.loss_carryforward_cap,
            pol.loss_carryforward_rounding,
        )
        .map_err(rate_err)?;
        sub_minor(ytd_pos, avail_loss.min(cap))?
    } else {
        ytd_pos
    };
    let (ytd_tax, k) = if ytd_base > 0 && comb.num() > 0 {
        (
            apply_rational_rate(ytd_base, comb, pol.rounding).map_err(rate_err)?,
            1,
        )
    } else {
        (0, 0)
    };
    let delta = sub_minor(ytd_tax, prior_tax)?;
    let mut entries = Vec::new();
    let s8 = CloseStage::Stage8CurrentTax;
    let (fb, rb) = if delta == 0 {
        (0, 0)
    } else if pol.special_tax_regime {
        let (e, p) = (
            pol.roles.code("special_regime_pnl")?,
            pol.roles.code("special_tax_payable")?,
        );
        let (dr, cr) = if delta > 0 { (e, p) } else { (p, e) };
        entries.push(pe(s8, dr, cr, abs_minor(delta)?, 0, cur).with_tax(Some("pnl_99"), None));
        (delta, 0)
    } else {
        let fw =
            i128::from(pol.profit_tax_fb_rate.num()) * i128::from(pol.profit_tax_rb_rate.den());
        let rw =
            i128::from(pol.profit_tax_rb_rate.num()) * i128::from(pol.profit_tax_fb_rate.den());
        let m = Money::new(delta, cur).map_err(rate_err)?;
        let sh = MoneyAllocation::allocate_keyed(m, &[("FB", fw), ("RB", rw)]).map_err(rate_err)?;
        let (fb, rb) = (sh["FB"].minor, sh["RB"].minor);
        let (e, p) = (
            pol.roles.code("current_tax_expense")?,
            pol.roles.code("profit_tax_payable")?,
        );
        for amt in [fb, rb] {
            if amt != 0 {
                let (dr, cr) = if amt > 0 { (e, p) } else { (p, e) };
                entries.push(pe(s8, dr, cr, amt.abs(), 0, cur).with_tax(Some("pnl_99"), None));
            }
        }
        (fb, rb)
    };
    Ok(CurrentProfitTaxPlan {
        period_current_tax_minor: delta,
        period_fb_minor: fb,
        period_rb_minor: rb,
        rounded_terms_k: k,
        entries,
    })
}

/// Stage 11: December 31 year-end reformation (`90.*`/`91.*`/`99.*` -> `84.01`/`84.02`).
pub fn plan_stage_11_year_reformation(
    period: &str,
    subaccounts: &BTreeMap<String, i64>,
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
) -> Result<YearReformationPlan, ProblemDetails> {
    if !period.ends_with("-12") {
        return Err(month_close_err(
            "aifina.ledger.year_reformation_requires_december",
            "Dec only",
            422,
        ));
    }
    let (h90, h91, h99) = (
        r.code("sales_pnl_hub")?,
        r.code("other_pnl_hub")?,
        r.code("year_reformation_hub")?,
    );
    let (c841, c842) = (r.code("retained_earnings")?, r.code("uncovered_loss")?);
    let mut bals = subaccounts.clone();
    let mut entries = Vec::new();
    for (pfx, hub) in [("90.", h90), ("91.", h91)] {
        close_group(&mut bals, &mut entries, pfx, hub, cur)?;
        let rem = bals.get(hub).copied().unwrap_or(0);
        if rem != 0 {
            let msg = format!("{hub} rem {rem}");
            return Err(month_close_err(
                "aifina.ledger.year_reformation_unbalanced_hub",
                msg,
                422,
            ));
        }
    }
    close_group(&mut bals, &mut entries, "99.", h99, cur)?;
    let net = bals.get(h99).copied().unwrap_or(0);
    if net != 0 {
        let (dr, cr, eq) = if net > 0 {
            (h99, c841, c841)
        } else {
            (c842, h99, c842)
        };
        entries.push(pe(
            CloseStage::Stage11YearReformation,
            dr,
            cr,
            abs_minor(net)?,
            0,
            cur,
        ));
        *bals.entry(h99.to_owned()).or_insert(0) = 0;
        let equity = bals.entry(eq.to_owned()).or_default();
        *equity = sum_minor([*equity, net])?;
    }
    Ok(YearReformationPlan {
        entries,
        net_annual_result_minor: net,
        closing_balances_after: bals,
    })
}

fn close_group(
    bals: &mut BTreeMap<String, i64>,
    entries: &mut Vec<PlannedCloseEntry>,
    pfx: &str,
    hub: &str,
    cur: CurrencyCode,
) -> Result<(), ProblemDetails> {
    let leaves: Vec<_> = bals
        .iter()
        .filter(|(k, v)| k.starts_with(pfx) && k.as_str() != hub && **v != 0)
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    for (leaf, sc) in leaves {
        let (dr, cr) = if sc > 0 {
            (leaf.as_str(), hub)
        } else {
            (hub, leaf.as_str())
        };
        entries.push(pe(
            CloseStage::Stage11YearReformation,
            dr,
            cr,
            abs_minor(sc)?,
            0,
            cur,
        ));
        bals.insert(leaf, 0);
        let balance = bals.entry(hub.to_owned()).or_default();
        *balance = sum_minor([*balance, sc])?;
    }
    Ok(())
}
