//! Pure `#![no_std]` USN quarterly asset share validator.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::osno::{days_from_civil, parse_iso_date};
use crate::vat::codec::wire_money;

fn iso_day(date: &str) -> Result<i64, PackErr> {
    let (y, m, d) = parse_iso_date(date)?;
    Ok(days_from_civil(y, m, d))
}

/// Evaluates `ru.usn.asset_quarter` under `aifina:localization@2.0.0`.
pub fn evaluate_asset_quarter(
    req: &BatchEvalRequest,
    _policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let quarter_end = req_str(facts, "quarter_end")?;
    let (_, q_month, _) = parse_iso_date(quarter_end)?;
    if q_month % 3 != 0 {
        let res_jcs = jcs_obj(&[("quarter_close_required", JVal::Bool(false))]);
        let item = trace_item(
            &req.operation_code,
            &req.effective_date,
            "asset_quarter",
            res_jcs.clone(),
        );
        return Ok((vec![item], res_jcs));
    }

    let ccy = req_str(facts, "currency")?;
    let op_date = req_str(facts, "operation_date")?;
    let paid = req_minor_str(req_obj(facts, "paid")?, "minor")?;
    let gross = req_minor_str(req_obj(facts, "gross")?, "minor")?;
    let paid_cap = paid.min(gross);
    let prior_recognized = req_minor_str(req_obj(facts, "prior_recognized")?, "minor")?;
    let expense_gr5 = req_minor_str(req_obj(facts, "expense_gr5")?, "minor")?;
    let new_recognized = req_minor_str(req_obj(facts, "new_recognized")?, "minor")?;

    if iso_day(op_date)? > iso_day(quarter_end)?
        || prior_recognized.checked_add(expense_gr5) != Some(new_recognized)
        || new_recognized > paid_cap
    {
        return Err(PackErr::invalid("invalid quarterly asset allocation"));
    }

    let res_jcs = jcs_obj(&[
        ("expense_gr5", wire_money(expense_gr5, ccy)),
        ("new_recognized", wire_money(new_recognized, ccy)),
        ("operation_date", JVal::Str(op_date.into())),
        ("quarter_close_required", JVal::Bool(true)),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "asset_quarter",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
