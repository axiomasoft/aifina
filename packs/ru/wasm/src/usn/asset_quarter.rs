//! Pure `#![no_std]` USN quarterly asset share validator.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::osno::{money_field, parse_iso_date};
use crate::vat::codec::wire_money;

fn is_quarter_end(date: &str) -> Result<bool, PackErr> {
    let (_, month, day) = parse_iso_date(date)?;
    Ok(matches!((month, day), (3 | 12, 31) | (6 | 9, 30)))
}

/// Evaluates `ru.usn.asset_quarter` under `aifina:localization@2.0.0`.
pub fn evaluate_asset_quarter(
    req: &BatchEvalRequest,
    _policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let quarter_end = req_str(facts, "quarter_end")?;
    super::lot::open_period(facts, quarter_end)?;
    if !is_quarter_end(quarter_end)? {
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
    super::lot::open_period(facts, op_date)?;
    let paid = money_field(facts, "paid", ccy)?;
    let gross = money_field(facts, "gross", ccy)?;
    let paid_cap = paid.min(gross);
    let prior_recognized = money_field(facts, "prior_recognized", ccy)?;
    let expense_gr5 = money_field(facts, "expense_gr5", ccy)?;
    let new_recognized = money_field(facts, "new_recognized", ccy)?;

    if !is_quarter_end(op_date)?
        || paid_cap < 0
        || prior_recognized < 0
        || new_recognized < 0
        || op_date > quarter_end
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
