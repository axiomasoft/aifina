//! Pure `#![no_std]` advance reclassification / storno validator & sales-book planner.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, req_bool, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::vat::codec::wire_money;

fn mismatch(detail: &str) -> PackErr {
    PackErr::new(
        "aifina.tax.settlement_allocation_mismatch",
        detail,
        "Ensure sealed VAT reclassification matches signed settlement and registered advance",
    )
}

/// Evaluates `ru.vat.advance_reclassification` under `aifina:localization@2.0.0`.
pub fn evaluate_reclassification(
    req: &BatchEvalRequest,
    _policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let restore = req_bool(facts, "restore")?;
    let ccy = req_str(facts, "currency")?;
    let prior_ccy = req_str(facts, "prior_currency")?;
    let seal_period = req_str(facts, "seal_vat_period")?;
    let prior_period = req_str(facts, "prior_vat_period")?;
    let delta_vat = req_minor_str(req_obj(facts, "delta_vat")?, "minor")?;
    let seal_vat = req_minor_str(req_obj(facts, "seal_vat")?, "minor")?;
    let delta_gross = req_minor_str(req_obj(facts, "delta_gross")?, "minor")?;
    let reporting_vat = req_minor_str(req_obj(facts, "reporting_vat")?, "minor")?;
    let open_vat = req_minor_str(req_obj(facts, "open_vat")?, "minor")?;
    let orig_vat = req_minor_str(req_obj(facts, "orig_vat")?, "minor")?;

    if seal_vat != delta_vat
        || (seal_vat > 0) != restore
        || (delta_gross > 0) != restore
        || (reporting_vat != 0 && (reporting_vat > 0) != restore)
        || prior_ccy != ccy
        || seal_period != prior_period
    {
        return Err(mismatch(
            "sealed VAT reclassification must match the signed settlement and registered advance",
        ));
    }

    let next_open = open_vat
        .checked_add(seal_vat)
        .ok_or_else(|| mismatch("open_vat overflow"))?;
    if next_open < 0 || next_open > orig_vat {
        return Err(mismatch(
            "registered advance balance cannot absorb its VAT reclassification",
        ));
    }

    let lock_status = req_str(facts, "period_lock_status")?;
    let seal_sheet = req_str(facts, "seal_sheet_kind")?;
    let (sheet_kind, supplement_no) = match seal_sheet {
        "main" if lock_status != "FILED_LOCKED" => ("main", "0"),
        "additional_sheet" => ("additional_sheet", "1"),
        _ => {
            return Err(mismatch(
                "the advance correction requires the applicable declaration sheet",
            ));
        }
    };

    let base = delta_gross
        .checked_sub(seal_vat)
        .ok_or_else(|| mismatch("reclassification base overflow"))?;
    let res_jcs = jcs_obj(&[
        ("base", wire_money(base, ccy)),
        ("next_open_vat", wire_money(next_open, ccy)),
        ("sheet_kind", JVal::Str(sheet_kind.into())),
        ("supplement_no", JVal::Str(supplement_no.into())),
        ("vat", wire_money(seal_vat, ccy)),
        ("vat_period", JVal::Str(prior_period.into())),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "advance_reclassification",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
