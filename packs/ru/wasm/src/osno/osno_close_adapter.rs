//! Pure `#![no_std]` OSNO Stage 8 FB/RB proportional allocation & close entry planner.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, req_i64, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::{PackErr, div_rounded_i128, parse_rounding_mode};
use crate::vat::codec::wire_money;

/// Evaluates `ru.osno.stage8_close_plan` under `aifina:localization@2.0.0`.
pub fn evaluate_stage8_plan(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let coa = req_obj(policy, "coa_profile")?;
    let exp_acc = req_str(coa, "current_tax_expense")?;
    let pay_acc = req_str(coa, "profit_tax_payable")?;

    let osno_pol = req_obj(policy, "osno")?;
    let fb_num = req_i64(osno_pol, "fb_rate_num")?;
    let fb_den = req_i64(osno_pol, "fb_rate_den")?;
    let rb_num = req_i64(osno_pol, "rb_rate_num")?;
    let rb_den = req_i64(osno_pol, "rb_rate_den")?;
    let rm = parse_rounding_mode(req_str(osno_pol, "rounding_mode")?)?;

    let ccy = req_str(facts, "currency")?;
    let period = req_str(facts, "period")?;
    let prior_ytd_tax = req_minor_str(req_obj(facts, "prior_ytd_current_tax")?, "minor")?;
    let new_fb_ytd = req_minor_str(req_obj(facts, "new_fb_ytd")?, "minor")?;
    let new_rb_ytd = req_minor_str(req_obj(facts, "new_rb_ytd")?, "minor")?;

    let fw = i128::from(fb_num) * i128::from(rb_den);
    let rw = i128::from(rb_num) * i128::from(fb_den);
    let total_w = fw + rw;
    let (p_fb, p_rb) = if prior_ytd_tax == 0 || total_w == 0 {
        (0_i64, 0_i64)
    } else {
        let fb = i64::try_from(div_rounded_i128(
            i128::from(prior_ytd_tax) * fw,
            total_w,
            rm,
        )?)
        .map_err(|_| PackErr::invalid("prior FB overflow"))?;
        (fb, prior_ytd_tax - fb)
    };

    let d_fb = new_fb_ytd
        .checked_sub(p_fb)
        .ok_or_else(|| PackErr::invalid("d_fb overflow"))?;
    let d_rb = new_rb_ytd
        .checked_sub(p_rb)
        .ok_or_else(|| PackErr::invalid("d_rb overflow"))?;
    let total_delta = d_fb
        .checked_add(d_rb)
        .ok_or_else(|| PackErr::invalid("total_delta overflow"))?;

    let mut items = Vec::new();
    for (lbl, amt) in [("FB", d_fb), ("RB", d_rb)] {
        if amt == 0 {
            continue;
        }
        let (dr, cr) = if amt > 0 {
            (exp_acc, pay_acc)
        } else {
            (pay_acc, exp_acc)
        };
        let res_jcs = jcs_obj(&[
            ("amount", wire_money(amt.abs(), ccy)),
            ("budget", JVal::Str(lbl.into())),
            ("credit_account", JVal::Str(cr.into())),
            ("debit_account", JVal::Str(dr.into())),
            ("memo", JVal::Str(format!("Stage 8 OSNO ({lbl}, {period})"))),
            ("tax_code", JVal::Str("pnl_99".into())),
        ]);
        items.push(trace_item(
            &req.operation_code,
            &req.effective_date,
            format!("osno_{lbl}"),
            res_jcs,
        ));
    }

    let summary = jcs_obj(&[
        ("entry_count", JVal::Str(items.len().to_string())),
        ("period_current_tax", wire_money(total_delta, ccy)),
        ("period_fb", wire_money(d_fb, ccy)),
        ("period_rb", wire_money(d_rb, ccy)),
    ]);
    Ok((items, summary))
}
