//! Pure `#![no_std]` Books 1137 / PP No. 26 rules: 4-date cutoff, 3-year deduction cap,
//! OS/NMA partial-split lock, and Section 3 whole-ruble rounding.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{
    JObj, JVal, jcs_obj, opt_str, req_bool, req_i64, req_minor_str, req_obj, req_str,
};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::{PackErr, RoundingMode, div_rounded_i128};
use crate::osno::{civil_from_days, days_from_civil, parse_iso_date};
use crate::vat::codec::{validate_cap_claim, wire_money};

/// Derives canonical quarterly VAT period (`YYYY-Q1..Q4`) from `YYYY-MM-DD`.
pub fn vat_period_for_date(date: &str) -> Result<String, PackErr> {
    let (y, m, _) = parse_iso_date(date)?;
    let q = ((m - 1) / 3) + 1;
    Ok(format!("{y:04}-Q{q}"))
}

fn parse_vat_period(p: &str) -> Result<(i64, u8), PackErr> {
    let b = p.as_bytes();
    if b.len() != 7 || &b[4..6] != b"-Q" {
        return Err(PackErr::invalid(format!("invalid vat_period `{p}`")));
    }
    let y: i64 = p[0..4]
        .parse()
        .map_err(|_| PackErr::invalid("invalid vat_period year"))?;
    let q: u8 = p[6..7]
        .parse()
        .map_err(|_| PackErr::invalid("invalid vat_period quarter"))?;
    if !(1..=4).contains(&q) {
        return Err(PackErr::invalid("quarter must be 1..=4"));
    }
    Ok((y, q))
}

fn format_iso_date(y: i64, m: u8, d: u8) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

fn quarter_cutoff_date(p: &str, day: i64) -> Result<String, PackErr> {
    if !(1..=28).contains(&day) {
        return Err(PackErr::invalid("cutoff_day must be 1..=28"));
    }
    let (y, q) = parse_vat_period(p)?;
    let (ny, nm) = [(y, 4), (y, 7), (y, 10), (y + 1, 1)][usize::from(q - 1)];
    Ok(format_iso_date(ny, nm, day as u8))
}

/// Converts Unix epoch milliseconds + UTC offset minutes to `YYYY-MM-DD` (pure integer math).
pub fn local_date_from_ms(ms: i64, tz_min: i64) -> Result<String, PackErr> {
    let offset_ms = tz_min
        .checked_mul(60_000)
        .ok_or_else(|| PackErr::invalid("tz_offset overflow"))?;
    let local_ms = ms
        .checked_add(offset_ms)
        .ok_or_else(|| PackErr::invalid("timestamp overflow"))?;
    let days = local_ms.div_euclid(86_400_000);
    Ok(civil_from_days(days))
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

/// Adds `years` to `YYYY-MM-DD` clamping Feb 29 to Feb 28 in non-leap years.
pub fn add_years_inclusive(date: &str, years: i64) -> Result<String, PackErr> {
    let (y, m, d) = parse_iso_date(date)?;
    let ty = y
        .checked_add(years)
        .ok_or_else(|| PackErr::invalid("year overflow"))?;
    let td = if m == 2 && d == 29 && !is_leap_year(ty) {
        28
    } else {
        d
    };
    Ok(format_iso_date(ty, m, td))
}

fn iso_day(date: &str) -> Result<i64, PackErr> {
    let (y, m, d) = parse_iso_date(date)?;
    Ok(days_from_civil(y, m, d))
}

fn statutory_limits(policy: &JObj) -> Result<&JObj, PackErr> {
    req_obj(req_obj(policy, "vat")?, "statutory_limits")
}

/// Evaluates `ru.vat.books_1137.four_date_cutoff` (4-date cutoff & Rule of 25th).
pub fn evaluate_four_date_cutoff(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let limits = statutory_limits(policy)?;
    let cutoff_day = req_i64(limits, "rule_25th_cutoff_day")?;

    let title_date = req_str(facts, "title_transfer_date")?;
    let receipt_date = req_str(facts, "physical_receipt_date")?;
    let sf_received_ms = req_i64(facts, "sf_received_at_ms")?;
    let tz_min = req_i64(facts, "org_tz_offset_minutes")?;
    let is_ukd_decrease = req_bool(facts, "is_ukd_decrease")?;
    let target_period = req_str(facts, "target_vat_period")?;
    let target_sheet = req_str(facts, "target_sheet_kind")?;
    let lock_status = req_str(facts, "period_lock_status")?;

    let tgt = parse_vat_period(target_period)?;
    let supplement_no = match target_sheet {
        "additional_sheet" => 1_i64,
        "main" => {
            if lock_status == "FILED_LOCKED" {
                return Err(PackErr::new(
                    "aifina.tax.period_locked",
                    format!("{target_period} main is FILED_LOCKED"),
                    "Target additional_sheet for filed-locked periods",
                ));
            }
            0_i64
        }
        other => {
            return Err(PackErr::invalid(format!(
                "unsupported target_sheet_kind `{other}`"
            )));
        }
    };

    let acc_date = if iso_day(title_date)? >= iso_day(receipt_date)? {
        title_date
    } else {
        receipt_date
    };
    let acc = vat_period_for_date(acc_date)?;
    let sf_local = local_date_from_ms(sf_received_ms, tz_min)?;
    let sf_p = vat_period_for_date(&sf_local)?;
    let cut = quarter_cutoff_date(&acc, cutoff_day)?;
    let mut min_p = if parse_vat_period(&sf_p)? > parse_vat_period(&acc)?
        && iso_day(&sf_local)? > iso_day(&cut)?
    {
        sf_p
    } else {
        acc
    };

    if is_ukd_decrease {
        let consent_ms = facts
            .get("buyer_consent_at_ms")
            .and_then(|v| match v {
                JVal::Int(n) => Some(*n),
                JVal::Str(s) => s.parse().ok(),
                _ => None,
            })
            .ok_or_else(|| {
                PackErr::new(
                    "aifina.tax.missing_buyer_consent",
                    "buyer consent timestamp required for UKD decrease",
                    "Provide buyer_consent_at_ms",
                )
            })?;
        let cp = vat_period_for_date(&local_date_from_ms(consent_ms, tz_min)?)?;
        let ckey = parse_vat_period(&cp)?;
        if tgt < ckey {
            return Err(PackErr::new(
                "aifina.tax.buyer_consent_period_mismatch",
                format!("UKD target {target_period} < consent {cp}"),
                "Claim UKD decrease in or after buyer consent quarter",
            ));
        }
        if ckey > parse_vat_period(&min_p)? {
            min_p = cp;
        }
    }
    if tgt < parse_vat_period(&min_p)? {
        return Err(PackErr::new(
            "aifina.tax.deduction_period_too_early",
            format!("target {target_period} < earliest {min_p}"),
            "Move deduction claim to earliest eligible VAT period",
        ));
    }

    let res_jcs = jcs_obj(&[
        ("resolved_sheet_kind", JVal::Str(target_sheet.into())),
        ("resolved_vat_period", JVal::Str(target_period.into())),
        ("sf_received_local_date", JVal::Str(sf_local)),
        ("supplement_no", JVal::Str(supplement_no.to_string())),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "four_date_cutoff",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}

/// Evaluates `ru.vat.books_1137.deduction_claim` (3-year cap, carryover, OS/NMA lock).
pub fn evaluate_deduction_claim(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let limits = statutory_limits(policy)?;
    let window_years = req_i64(limits, "deduction_window_years")?;

    let origin_kind = req_str(facts, "origin_kind")?;
    let source_period = req_str(facts, "source_period")?;
    let claim_period = req_str(facts, "claim_period")?;
    let orig_acceptance_date = req_str(facts, "orig_acceptance_date")?;
    let claim_date = req_str(facts, "claim_date")?;
    let no_partial_split = req_bool(facts, "no_partial_split")?;

    let orig_vat_obj = req_obj(facts, "orig_vat")?;
    let cum_obj = req_obj(facts, "cum_deducted")?;
    let claim_obj = req_obj(facts, "claim")?;
    let ccy = req_str(orig_vat_obj, "currency")?;
    if req_str(cum_obj, "currency")? != ccy || req_str(claim_obj, "currency")? != ccy {
        return Err(PackErr::invalid("deduction claim currency mismatch"));
    }
    let orig_vat_minor = req_minor_str(orig_vat_obj, "minor")?;
    let cum_minor = req_minor_str(cum_obj, "minor")?;
    let claim_minor = req_minor_str(claim_obj, "minor")?;

    let no_carry = matches!(
        origin_kind,
        "ADVANCE_VAT_76" | "TAX_AGENT_76_NA" | "UKD_ADJUSTMENT"
    );
    if no_carry && claim_period != source_period {
        return Err(PackErr::new(
            "aifina.tax.vat_carryover_not_allowed",
            "carryover forbidden for this origin_kind",
            "Claim in source_period",
        ));
    }

    let expiry = match opt_str(facts, "window_expires_on")? {
        Some(pinned) => pinned.to_string(),
        None => add_years_inclusive(orig_acceptance_date, window_years)?,
    };
    if iso_day(claim_date)? > iso_day(&expiry)? {
        return Err(PackErr::new(
            "aifina.tax.vat_deduction_window_expired",
            format!("claim {claim_date} > expiry {expiry}"),
            "3-year statutory deduction window has expired",
        ));
    }

    let os_lock = no_partial_split || origin_kind == "FIXED_OR_INTANGIBLE_ASSET";
    let new_cum = validate_cap_claim(orig_vat_minor, cum_minor, claim_minor, os_lock)?;

    let res_jcs = jcs_obj(&[
        ("new_cum_deducted", wire_money(new_cum, ccy)),
        ("remaining_vat", wire_money(orig_vat_minor - new_cum, ccy)),
        ("window_expires_on", JVal::Str(expiry)),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "deduction_claim",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}

/// Evaluates `ru.vat.books_1137.section3_rounding` (Art. 52 p. 6 whole-ruble write-off).
pub fn evaluate_section3_rounding(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let limits = statutory_limits(policy)?;
    let max_delta = req_i64(limits, "section3_ruble_rounding_max_minor")?;
    let coa = req_obj(policy, "coa_profile")?;
    let vat_payable = req_str(coa, "vat_payable")?;
    let other_income = req_str(coa, "other_income")?;
    let other_expense = req_str(coa, "other_expense")?;

    let net_vat_obj = req_obj(facts, "net_vat")?;
    let ccy = req_str(net_vat_obj, "currency")?;
    let net_minor = req_minor_str(net_vat_obj, "minor")?;
    let rounded = i64::try_from(div_rounded_i128(
        i128::from(net_minor),
        1,
        RoundingMode::WholeUnitHalfUp,
    )?)
    .map_err(|_| PackErr::invalid("rounded payable overflow"))?;
    let delta = net_minor
        .checked_sub(rounded)
        .ok_or_else(|| PackErr::invalid("rounding delta overflow"))?;
    if delta.abs() > max_delta {
        return Err(PackErr::invalid("section 3 rounding delta exceeds ceiling"));
    }

    let res_jcs = if delta == 0 {
        jcs_obj(&[
            ("entry_required", JVal::Bool(false)),
            ("nu_amount_minor", JVal::Str("0".into())),
            ("rounded_payable", wire_money(rounded, ccy)),
        ])
    } else {
        let (dr, cr) = if delta > 0 {
            (vat_payable, other_income)
        } else {
            (other_expense, vat_payable)
        };
        jcs_obj(&[
            ("amount", wire_money(delta.abs(), ccy)),
            ("credit_account", JVal::Str(cr.into())),
            ("debit_account", JVal::Str(dr.into())),
            ("entry_required", JVal::Bool(true)),
            ("nu_amount_minor", JVal::Str("0".into())),
            ("rounded_payable", wire_money(rounded, ccy)),
        ])
    };
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "section3_rounding",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
