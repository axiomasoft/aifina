//! Pure `#![no_std]` advance unallocation / reversal sheet routing & balance restoration validator.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::vat::codec::wire_money;

fn invalid(detail: &str) -> PackErr {
    PackErr::new(
        "aifina.tax.settlement_allocation_mismatch",
        detail,
        "Verify booked advance deduction sign and period lock state",
    )
}

/// Evaluates `ru.vat.advance_unallocation` under `aifina:localization@2.0.0`.
pub fn evaluate_unallocation(
    req: &BatchEvalRequest,
    _policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let period = req_str(facts, "vat_period")?;
    let ccy = req_str(facts, "currency")?;
    let period_lock = req_str(facts, "period_lock_status")?;
    let financial_lock = req_str(facts, "financial_lock_status")?;

    let (sheet_kind, supplement_no) = if period_lock == "FILED_LOCKED" || financial_lock != "OPEN" {
        ("additional_sheet", "1")
    } else {
        ("main", "0")
    };

    let delta_vat = req_minor_str(req_obj(facts, "delta_vat")?, "minor")?;
    if delta_vat >= 0 {
        return Err(invalid(
            "a booked advance deduction must reduce the settlement position",
        ));
    }
    let open_vat = req_minor_str(req_obj(facts, "open_vat")?, "minor")?;
    let orig_vat = req_minor_str(req_obj(facts, "orig_vat")?, "minor")?;
    let restored_open = open_vat
        .checked_sub(delta_vat)
        .ok_or_else(|| invalid("restored open_vat overflow"))?;
    if restored_open > orig_vat {
        return Err(invalid(
            "the booked advance balance cannot absorb its original settlement leg",
        ));
    }

    let res_jcs = jcs_obj(&[
        ("restored_open_vat", wire_money(restored_open, ccy)),
        ("sheet_kind", JVal::Str(sheet_kind.into())),
        ("supplement_no", JVal::Str(supplement_no.into())),
        ("vat_period", JVal::Str(period.into())),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "advance_unallocation",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
