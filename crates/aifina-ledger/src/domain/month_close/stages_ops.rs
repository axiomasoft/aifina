//! Pure domain calculators for Stages 1A..1D and 3..4 (re-exporting Stages 5..7).

use aifina_core::{
    CurrencyCode, Money, MoneyAllocation, ProblemDetails, RoundingMode, apply_rational_rate,
};

pub use super::cost_allocation::{
    AllocationBaseKind, CostClosingPlan, allocate_cost_pool_hamilton, plan_stage_5_6_cost_closing,
    plan_stage_7_financial_result,
};
use super::inputs::{
    AssetScheduleInput, AvcoTrueUpInput, DoubtfulDebtInput, NormativeExpenseInput,
    PrepaidDeferredInput, VacationReserveInput,
};
use super::{CloseStage, PlannedCloseEntry, abs_minor, month_close_err, sub_minor, sum_minor};
use crate::domain::periods::statutory_policy::{MonthCloseAccountRoles, PinnedMonthClosePolicy};

/// Result of Stage 4 YTD normative expense evaluation for one normative rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormativeCapOutcome {
    /// Rule code (`NORMATIVE_4PCT_FOT` / `NORMATIVE_1PCT_REV`).
    pub norm_code: String,
    /// YTD statutory ceiling.
    pub ytd_cap_minor: i64,
    /// Incremental NU admitted this period (signed).
    pub period_admitted_nu_minor: i64,
    /// Signed NU tax-ledger adjustment emitted this period (`period_admitted_nu - period_booked_nu`).
    pub period_nu_adjustment_minor: i64,
    /// Permanent non-deductible excess YTD (`ytd_actual_bu - ytd_admitted_nu`).
    pub permanent_excess_minor: i64,
}

/// Complete Stage 4 outcome carrying both audit outcomes and tax-ledger adjustment postings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage4NormativePlan {
    /// Per-rule normative cap outcomes.
    pub outcomes: Vec<NormativeCapOutcome>,
    /// Balanced NU-only tax-ledger entries tagged `PERM_ART264_CAP_EXCESS`.
    pub entries: Vec<PlannedCloseEntry>,
    /// Total incremental NU admitted across all rules.
    pub total_period_admitted_nu_minor: i64,
    /// Total permanent non-deductible excess YTD across all rules.
    pub total_permanent_excess_minor: i64,
}

pub(super) fn rate_err(e: impl ToString) -> ProblemDetails {
    month_close_err("aifina.ledger.overflow", e.to_string(), 422)
}

pub(super) fn bad(m: impl Into<String>) -> ProblemDetails {
    month_close_err("aifina.validation.invalid_payload", m, 422)
}

pub(super) fn pe(
    st: CloseStage,
    dr: &str,
    cr: &str,
    bu: i64,
    nu: i64,
    cur: CurrencyCode,
) -> PlannedCloseEntry {
    PlannedCloseEntry::new(st, dr, cr, bu, nu, cur, None, format!("{st:?}"))
}

pub(super) fn split_two(
    total: i64,
    cur: CurrencyCode,
    keep: i128,
    close: i128,
) -> Result<(i64, i64), ProblemDetails> {
    if total <= 0 {
        return Ok((0, 0));
    }
    if keep <= 0 {
        return Ok((0, total));
    }
    if close <= 0 {
        return Ok((total, 0));
    }
    let m = Money::new(total, cur).map_err(rate_err)?;
    let s = MoneyAllocation::allocate_keyed(m, &[("close", close), ("keep", keep)])
        .map_err(rate_err)?;
    Ok((s["keep"].minor, s["close"].minor))
}

/// Plans balanced entry (or two independent balanced entries when BU and NU have opposite signs).
#[expect(clippy::too_many_arguments, reason = "compact dual-measure emitter")]
pub(super) fn push_signed_bu_nu(
    out: &mut Vec<PlannedCloseEntry>,
    st: CloseStage,
    pos_pair: (&str, &str),
    neg_pair: (&str, &str),
    bu: i64,
    nu: i64,
    cur: CurrencyCode,
    orig: Option<&str>,
    diff: Option<&str>,
) -> Result<(), ProblemDetails> {
    if bu == 0 && nu == 0 {
        return Ok(());
    }
    if bu >= 0 && nu >= 0 {
        out.push(pe(st, pos_pair.0, pos_pair.1, bu, nu, cur).with_tax(orig, diff));
    } else if bu <= 0 && nu <= 0 {
        out.push(
            pe(
                st,
                neg_pair.0,
                neg_pair.1,
                abs_minor(bu)?,
                abs_minor(nu)?,
                cur,
            )
            .with_tax(orig, diff),
        );
    } else if bu > 0 {
        // BU positive, NU negative -> separate balanced groups so neither leg is clamped!
        out.push(pe(st, pos_pair.0, pos_pair.1, bu, 0, cur).with_tax(orig, diff));
        out.push(pe(st, neg_pair.0, neg_pair.1, 0, abs_minor(nu)?, cur).with_tax(orig, diff));
    } else {
        // BU negative, NU positive -> separate balanced groups!
        out.push(pe(st, neg_pair.0, neg_pair.1, abs_minor(bu)?, 0, cur).with_tax(orig, diff));
        out.push(pe(st, pos_pair.0, pos_pair.1, 0, nu, cur).with_tax(orig, diff));
    }
    Ok(())
}

/// Stage 1A: depreciation (`02.01`/`05.01`) and lease interest (`91.02 <-> 76.07.5`).
pub fn plan_stage_1a_assets(
    assets: &[AssetScheduleInput],
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
) -> Result<Vec<PlannedCloseEntry>, ProblemDetails> {
    let mut out = Vec::new();
    for it in assets {
        if !it.schedule_present {
            let m = format!("ERR_MISSING_SCHEDULE: `{}`", it.object_id);
            return Err(month_close_err(
                "aifina.ledger.missing_close_schedule",
                m,
                422,
            ));
        }
        if it.bu_minor < 0 || it.nu_minor < 0 {
            return Err(bad("Stage 1A < 0"));
        }
        if it.bu_minor == 0 && it.nu_minor == 0 {
            continue;
        }
        let (dr, cr) = match it.kind.as_str() {
            "FA_DEPR" => (r.code("main_production")?, r.code("fa_depreciation")?),
            "INTANGIBLE_AMORT" => (r.code("main_production")?, r.code("intangible_amort")?),
            "LEASE_INTEREST" => (r.code("other_expense")?, r.code("lease_interest")?),
            k => return Err(bad(format!("bad 1A `{k}`"))),
        };
        let d = (it.bu_minor != it.nu_minor).then_some("TEMP_CARRYING_DIFF");
        let e = PlannedCloseEntry::new(
            CloseStage::Stage1aAssets,
            dr,
            cr,
            it.bu_minor,
            it.nu_minor,
            cur,
            Some(it.object_id.to_string()),
            format!("Stage1A {} {}", it.kind, it.object_id),
        );
        out.push(e.with_tax(Some("pnl_99"), d));
    }
    Ok(out)
}

/// Stage 1B: calendar-day allocation for prepaid (`97.21`) and deferred revenue (`98.01`).
pub fn plan_stage_1b_prepaid_deferred(
    items: &[PrepaidDeferredInput],
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
) -> Result<Vec<PlannedCloseEntry>, ProblemDetails> {
    let mut out = Vec::new();
    for it in items {
        let el = it.elapsed_days_cumulative;
        if it.total_days <= 0
            || el < 0
            || el > it.total_days
            || it.total_bu_minor < 0
            || it.total_nu_minor < 0
        {
            return Err(bad("bad Stage 1B"));
        }
        let rem = it.total_days - el;
        let (bc, _) = split_two(it.total_bu_minor, cur, i128::from(el), i128::from(rem))?;
        let (nc, _) = split_two(it.total_nu_minor, cur, i128::from(el), i128::from(rem))?;
        let bt = if rem == 0 {
            it.total_bu_minor
        } else if el == 0 {
            0
        } else {
            bc
        };
        let nt = if rem == 0 {
            it.total_nu_minor
        } else if el == 0 {
            0
        } else {
            nc
        };
        let (bd, nd) = (
            sub_minor(bt, it.already_recognized_bu_minor)?,
            sub_minor(nt, it.already_recognized_nu_minor)?,
        );
        if bd <= 0 && nd <= 0 {
            continue;
        }
        let (dr, cr) = match it.kind.as_str() {
            "PREPAID_97" => (r.code("admin_overhead")?, r.code("prepaid_expense")?),
            "DEFERRED_REV_98" => (r.code("deferred_revenue")?, r.code("revenue")?),
            k => return Err(bad(format!("bad 1B `{k}`"))),
        };
        let e = pe(
            CloseStage::Stage1bPrepaidDeferred,
            dr,
            cr,
            bd.max(0),
            nd.max(0),
            cur,
        );
        out.push(e.with_tax(Some("pnl_99"), (bd != nd).then_some("TEMP_CARRYING_DIFF")));
    }
    Ok(out)
}

/// Stage 1C: vacation reserve cumulative target delta (`96.01`), planning BU and NU independently.
pub fn plan_stage_1c_vacation_reserve(
    v: &VacationReserveInput,
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
) -> Result<Vec<PlannedCloseEntry>, ProblemDetails> {
    let (db, dn) = (
        sub_minor(v.target_bu_minor, v.current_bu_minor)?,
        sub_minor(v.target_nu_minor, v.current_nu_minor)?,
    );
    let mut out = Vec::new();
    push_signed_bu_nu(
        &mut out,
        CloseStage::Stage1cVacationReserve,
        (r.code("admin_overhead")?, r.code("vacation_reserve")?),
        (r.code("vacation_reserve")?, r.code("other_income")?),
        db,
        dn,
        cur,
        Some("pnl_99"),
        (db != dn).then_some("TEMP_CARRYING_DIFF"),
    )?;
    Ok(out)
}

/// Stage 1D: inventory AVCO true-up (`90.02.1 <-> 41.01`), planning BU and NU independently.
pub fn plan_stage_1d_avco_true_up(
    a: &AvcoTrueUpInput,
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
) -> Result<Vec<PlannedCloseEntry>, ProblemDetails> {
    let mut out = Vec::new();
    push_signed_bu_nu(
        &mut out,
        CloseStage::Stage1dAvcoTrueUp,
        (r.code("cogs")?, r.code("inventory")?),
        (r.code("inventory")?, r.code("cogs")?),
        a.bu_delta_minor,
        a.nu_delta_minor,
        cur,
        Some("pnl_99"),
        (a.bu_delta_minor != a.nu_delta_minor).then_some("TEMP_CARRYING_DIFF"),
    )?;
    Ok(out)
}

/// Stage 3: doubtful debt reserve (`63.01`), deducting counter-AP in NU (Art. 266) and
/// planning BU and NU directions independently when their signs diverge.
pub fn plan_stage_3_doubtful_debt(
    items: &[DoubtfulDebtInput],
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
    rnd: RoundingMode,
) -> Result<Vec<PlannedCloseEntry>, ProblemDetails> {
    let mut out = Vec::new();
    let (oe, dd, oi) = (
        r.code("other_expense")?,
        r.code("doubtful_debt")?,
        r.code("other_income")?,
    );
    for it in items {
        if it.overdue_ar_minor < 0 || it.counter_ap_minor < 0 {
            return Err(bad("Stage 3 < 0"));
        }
        let bt = apply_rational_rate(it.overdue_ar_minor, it.bu_rate, rnd).map_err(rate_err)?;
        let nb = (it.overdue_ar_minor - it.counter_ap_minor).max(0);
        let nt = apply_rational_rate(nb, it.nu_rate, rnd).map_err(rate_err)?;
        let (db, dn) = (
            sub_minor(bt, it.current_bu_reserve_minor)?,
            sub_minor(nt, it.current_nu_reserve_minor)?,
        );
        push_signed_bu_nu(
            &mut out,
            CloseStage::Stage3DoubtfulDebt,
            (oe, dd),
            (dd, oi),
            db,
            dn,
            cur,
            Some("pnl_99"),
            (db != dn).then_some("TEMP_CARRYING_DIFF"),
        )?;
    }
    Ok(out)
}

/// Stage 4: YTD normative expense ceilings (`4%` FOT / `1%` revenue) resolved from the verified pack,
/// aggregating rows by `norm_code` so each annual statutory ceiling and rule rounding mode applies once,
/// and carrying the signed NU tax-ledger adjustment and `PERM_ART264_CAP_EXCESS` tag downstream.
pub fn evaluate_stage_4_normative_expenses(
    items: &[NormativeExpenseInput],
    live_ytd_fot_minor: i64,
    pol: &PinnedMonthClosePolicy,
    cur: CurrencyCode,
) -> Result<Stage4NormativePlan, ProblemDetails> {
    #[derive(Default)]
    struct RuleTotals {
        ytd_actual_bu_minor: i64,
        ytd_base_minor: Option<i64>,
        already_admitted_nu_minor: i64,
        period_booked_nu_minor: i64,
    }
    let (oe, clr) = (
        pol.roles.code("other_expense")?,
        pol.roles.code("tax_norm_clearing")?,
    );
    let mut grouped: std::collections::BTreeMap<String, RuleTotals> =
        std::collections::BTreeMap::new();
    for it in items {
        if it.ytd_actual_bu_minor < 0
            || it.ytd_base_minor < 0
            || it.already_admitted_nu_minor < 0
            || it.period_booked_nu_minor < 0
        {
            return Err(bad("Stage 4 < 0"));
        }
        if !matches!(
            it.norm_code.as_str(),
            "NORMATIVE_4PCT_FOT" | "NORMATIVE_1PCT_REV"
        ) {
            return Err(bad(format!("unknown normative rule `{}`", it.norm_code)));
        }
        let acc = grouped.entry(it.norm_code.clone()).or_default();
        acc.ytd_actual_bu_minor = sum_minor([acc.ytd_actual_bu_minor, it.ytd_actual_bu_minor])?;
        acc.already_admitted_nu_minor =
            sum_minor([acc.already_admitted_nu_minor, it.already_admitted_nu_minor])?;
        acc.period_booked_nu_minor =
            sum_minor([acc.period_booked_nu_minor, it.period_booked_nu_minor])?;
        if it.ytd_base_minor > 0 {
            match acc.ytd_base_minor {
                Some(prev) if prev != it.ytd_base_minor => {
                    return Err(bad(format!(
                        "conflicting ytdBaseMinor ({prev} vs {}) for `{}`",
                        it.ytd_base_minor, it.norm_code
                    )));
                }
                _ => acc.ytd_base_minor = Some(it.ytd_base_minor),
            }
        }
    }
    let mut outcomes = Vec::with_capacity(grouped.len());
    let mut entries = Vec::new();
    let (mut tot_adm, mut tot_exc) = (0i64, 0i64);
    for (norm_code, acc) in grouped {
        let base_in = acc.ytd_base_minor.unwrap_or(0);
        let (cap_rate, cap_rnd, effective_base) = match norm_code.as_str() {
            "NORMATIVE_4PCT_FOT" => (
                pol.normative_fot_cap_rate,
                pol.normative_fot_rounding,
                base_in
                    .checked_add(live_ytd_fot_minor.max(0))
                    .ok_or_else(|| rate_err("Stage 4 FOT overflow"))?,
            ),
            "NORMATIVE_1PCT_REV" => (
                pol.normative_rev_cap_rate,
                pol.normative_rev_rounding,
                base_in,
            ),
            other => return Err(bad(format!("unknown normative rule `{other}`"))),
        };
        let cap = apply_rational_rate(effective_base, cap_rate, cap_rnd).map_err(rate_err)?;
        let ytd_adm = acc.ytd_actual_bu_minor.min(cap);
        let period_adm = ytd_adm
            .checked_sub(acc.already_admitted_nu_minor)
            .ok_or_else(|| rate_err("Stage 4 admitted overflow"))?;
        let nu_adj = period_adm
            .checked_sub(acc.period_booked_nu_minor)
            .ok_or_else(|| rate_err("Stage 4 nu_adj overflow"))?;
        let exc = sub_minor(acc.ytd_actual_bu_minor, ytd_adm)?;
        if nu_adj != 0 {
            let (dr, cr) = if nu_adj > 0 { (oe, clr) } else { (clr, oe) };
            let entry = PlannedCloseEntry::new(
                CloseStage::Stage4NormativeExpenses,
                dr,
                cr,
                0,
                abs_minor(nu_adj)?,
                cur,
                Some(norm_code.clone()),
                format!("Stage4 {norm_code} NU adj"),
            )
            .with_tax(Some("pnl_99"), Some("PERM_ART264_CAP_EXCESS"));
            entries.push(entry);
        }
        tot_adm = sum_minor([tot_adm, period_adm])?;
        tot_exc = sum_minor([tot_exc, exc])?;
        outcomes.push(NormativeCapOutcome {
            norm_code,
            ytd_cap_minor: cap,
            period_admitted_nu_minor: period_adm,
            period_nu_adjustment_minor: nu_adj,
            permanent_excess_minor: exc,
        });
    }
    Ok(Stage4NormativePlan {
        outcomes,
        entries,
        total_period_admitted_nu_minor: tot_adm,
        total_permanent_excess_minor: tot_exc,
    })
}
