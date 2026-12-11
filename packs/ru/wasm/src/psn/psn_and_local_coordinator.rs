//! Pure `#![no_std]` PSN patent registry evaluation summary & cross-limit validator.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, opt_str, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::vat::codec::wire_money;

/// Evaluates `ru.psn.evaluate_summary` under `aifina:localization@2.0.0`.
pub fn evaluate_psn_summary(
    req: &BatchEvalRequest,
    _policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let patent_number = req_str(facts, "patent_number")?;
    let oktmo = req_str(facts, "oktmo")?;
    let activity_code = req_str(facts, "activity_code")?;
    if patent_number.trim().is_empty() || oktmo.trim().is_empty() || activity_code.trim().is_empty()
    {
        return Err(PackErr::invalid(
            "patent_number, oktmo, and activity_code are required",
        ));
    }

    let pvd_obj = req_obj(facts, "potential_annual_income")?;
    let ccy = req_str(pvd_obj, "currency")?;
    let pvd = req_minor_str(pvd_obj, "minor")?;
    let calc_tax = req_minor_str(req_obj(facts, "calculated_patent_tax")?, "minor")?;
    let pay_1 = req_minor_str(req_obj(facts, "pay_1")?, "minor")?;
    let pay_2 = req_minor_str(req_obj(facts, "pay_2")?, "minor")?;
    let ins_red = req_minor_str(req_obj(facts, "insurance_reduction")?, "minor")?;
    let status = req_str(facts, "status")?;
    let pay_1_due = req_str(facts, "pay_1_due_on")?;
    let pay_2_due = opt_str(facts, "pay_2_due_on")?;

    let retro_usn_reclass = status == "LOST_RIGHT_RETRO_USN";
    let res_jcs = jcs_obj(&[
        ("activity_code", JVal::Str(activity_code.into())),
        ("calculated_patent_tax", wire_money(calc_tax, ccy)),
        ("insurance_reduction", wire_money(ins_red, ccy)),
        ("oktmo", JVal::Str(oktmo.into())),
        ("patent_number", JVal::Str(patent_number.into())),
        ("pay_1", wire_money(pay_1, ccy)),
        ("pay_1_due_on", JVal::Str(pay_1_due.into())),
        ("pay_2", wire_money(pay_2, ccy)),
        (
            "pay_2_due_on",
            pay_2_due.map_or(JVal::Null, |s| JVal::Str(s.into())),
        ),
        ("potential_annual_income", wire_money(pvd, ccy)),
        (
            "retro_usn_reclassification_required",
            JVal::Bool(retro_usn_reclass),
        ),
        ("status", JVal::Str(status.into())),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "psn_summary",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
