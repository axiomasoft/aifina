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
use super::{CloseStage, PlannedCloseEntry, month_close_err};
use crate::domain::periods::statutory_policy::MonthCloseAccountRoles;

/// Result of Stage 4 YTD normative expense evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormativeCapOutcome {
    /// Rule code (`NORMATIVE_4PCT_FOT` / `NORMATIVE_1PCT_REV`).
    pub norm_code: String,
    /// YTD statutory ceiling.
    pub ytd_cap_minor: i64,
    /// Incremental NU admitted this period.
    pub period_admitted_nu_minor: i64,
    /// Permanent non-deductible excess.
    pub permanent_excess_minor: i64,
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
    if total <= 0 || keep <= 0 || close <= 0 {
        return Ok((0, total));
    }
    let m = Money::new(total, cur).map_err(rate_err)?;
    let s = MoneyAllocation::allocate_keyed(m, &[("close", close), ("keep", keep)])
        .map_err(rate_err)?;
    Ok((s["keep"].minor, s["close"].minor))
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
        let e = pe(
            CloseStage::Stage1aAssets,
            dr,
            cr,
            it.bu_minor,
            it.nu_minor,
            cur,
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
            bt - it.already_recognized_bu_minor,
            nt - it.already_recognized_nu_minor,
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

/// Stage 1C: vacation reserve cumulative target delta (`96.01`).
pub fn plan_stage_1c_vacation_reserve(
    v: &VacationReserveInput,
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
) -> Result<Vec<PlannedCloseEntry>, ProblemDetails> {
    let (db, dn) = (
        v.target_bu_minor - v.current_bu_minor,
        v.target_nu_minor - v.current_nu_minor,
    );
    if db == 0 && dn == 0 {
        return Ok(Vec::new());
    }
    let (dr, cr, bu, nu) = if db >= 0 {
        (
            r.code("admin_overhead")?,
            r.code("vacation_reserve")?,
            db,
            dn.max(0),
        )
    } else {
        (
            r.code("vacation_reserve")?,
            r.code("other_income")?,
            db.abs(),
            dn.min(0).abs(),
        )
    };
    let e = pe(CloseStage::Stage1cVacationReserve, dr, cr, bu, nu, cur);
    Ok(vec![e.with_tax(
        Some("pnl_99"),
        (bu != nu).then_some("TEMP_CARRYING_DIFF"),
    )])
}

/// Stage 1D: inventory AVCO true-up (`90.02.1 <-> 41.01`).
pub fn plan_stage_1d_avco_true_up(
    a: &AvcoTrueUpInput,
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
) -> Result<Vec<PlannedCloseEntry>, ProblemDetails> {
    if a.bu_delta_minor == 0 && a.nu_delta_minor == 0 {
        return Ok(Vec::new());
    }
    let (dr, cr, bu, nu) = if a.bu_delta_minor >= 0 {
        (
            r.code("cogs")?,
            r.code("inventory")?,
            a.bu_delta_minor,
            a.nu_delta_minor.max(0),
        )
    } else {
        (
            r.code("inventory")?,
            r.code("cogs")?,
            a.bu_delta_minor.abs(),
            a.nu_delta_minor.min(0).abs(),
        )
    };
    let e = pe(CloseStage::Stage1dAvcoTrueUp, dr, cr, bu, nu, cur);
    Ok(vec![e.with_tax(
        Some("pnl_99"),
        (bu != nu).then_some("TEMP_CARRYING_DIFF"),
    )])
}

/// Stage 3: doubtful debt reserve (`63.01`), deducting counter-AP in NU (Art. 266).
pub fn plan_stage_3_doubtful_debt(
    items: &[DoubtfulDebtInput],
    r: &MonthCloseAccountRoles,
    cur: CurrencyCode,
    rnd: RoundingMode,
) -> Result<Vec<PlannedCloseEntry>, ProblemDetails> {
    let mut out = Vec::new();
    for it in items {
        if it.overdue_ar_minor < 0 || it.counter_ap_minor < 0 {
            return Err(bad("Stage 3 < 0"));
        }
        let bt = apply_rational_rate(it.overdue_ar_minor, it.bu_rate, rnd).map_err(rate_err)?;
        let nb = it.overdue_ar_minor.saturating_sub(it.counter_ap_minor);
        let nt = apply_rational_rate(nb, it.nu_rate, rnd).map_err(rate_err)?;
        let (db, dn) = (
            bt - it.current_bu_reserve_minor,
            nt - it.current_nu_reserve_minor,
        );
        if db == 0 && dn == 0 {
            continue;
        }
        let (dr, cr, bu, nu) = if db >= 0 {
            (
                r.code("other_expense")?,
                r.code("doubtful_debt")?,
                db,
                dn.max(0),
            )
        } else {
            (
                r.code("doubtful_debt")?,
                r.code("other_income")?,
                db.abs(),
                dn.min(0).abs(),
            )
        };
        let e = pe(CloseStage::Stage3DoubtfulDebt, dr, cr, bu, nu, cur);
        out.push(e.with_tax(Some("pnl_99"), (bu != nu).then_some("TEMP_CARRYING_DIFF")));
    }
    Ok(out)
}

/// Stage 4: YTD normative expense ceilings (`4%` FOT / `1%` revenue).
pub fn evaluate_stage_4_normative_expenses(
    items: &[NormativeExpenseInput],
    rnd: RoundingMode,
) -> Result<Vec<NormativeCapOutcome>, ProblemDetails> {
    items
        .iter()
        .map(|it| {
            if it.ytd_actual_bu_minor < 0
                || it.ytd_base_minor < 0
                || it.already_admitted_nu_minor < 0
            {
                return Err(bad("Stage 4 < 0"));
            }
            let cap = apply_rational_rate(it.ytd_base_minor, it.cap_rate, rnd).map_err(rate_err)?;
            let adm = it.ytd_actual_bu_minor.min(cap);
            Ok(NormativeCapOutcome {
                norm_code: it.norm_code.clone(),
                ytd_cap_minor: cap,
                period_admitted_nu_minor: adm.saturating_sub(it.already_admitted_nu_minor),
                permanent_excess_minor: it.ytd_actual_bu_minor.saturating_sub(adm),
            })
        })
        .collect()
}
