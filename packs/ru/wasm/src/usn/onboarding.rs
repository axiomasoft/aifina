//! Pure `#![no_std]` USN VAT onboarding eligibility & automatic exemption evaluator.

#![forbid(unsafe_code)]

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, req_i64, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::{PackErr, parse_i64_str};
use crate::vat::codec::wire_money;

/// Evaluates `ru.usn.onboarding_eligibility` under `aifina:localization@2.0.0`.
pub fn evaluate_onboarding(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let tax_year = req_i64(facts, "tax_year")?;
    let year_key = tax_year.to_string();
    let usn_years = req_obj(policy, "usn_year")?;
    let cap = req_obj(usn_years, &year_key)?;

    let prior_exemption = parse_i64_str(req_str(cap, "prior_exemption_minor")?)?;
    let current_exemption = parse_i64_str(req_str(cap, "exemption_minor")?)?;
    let vat_5_ceiling = parse_i64_str(req_str(cap, "vat_5_ceiling_minor")?)?;
    let vat_7_ceiling = parse_i64_str(req_str(cap, "vat_7_ceiling_minor")?)?;

    let prior_obj = req_obj(facts, "prior_income")?;
    let curr_obj = req_obj(facts, "current_income")?;
    let ccy = req_str(curr_obj, "currency")?;
    if req_str(prior_obj, "currency")? != ccy {
        return Err(PackErr::invalid("onboarding income currency mismatch"));
    }
    let prior_income = req_minor_str(prior_obj, "minor")?;
    let current_income = req_minor_str(curr_obj, "minor")?;
    let requested_mode = req_str(facts, "requested_vat_mode")?;

    let auto_exempt = prior_income <= prior_exemption && current_income <= current_exemption;
    if requested_mode != "EXEMPT_145" && auto_exempt {
        return Err(PackErr::new(
            "aifina.tax.usn_vat_exemption_automatic_below_threshold",
            "confirmed cash income does not exceed the exemption threshold",
            "Use EXEMPT_145 when income is below statutory exemption threshold",
        ));
    }

    let eligible = match requested_mode {
        "EXEMPT_145" => auto_exempt,
        "VAT_5" => !auto_exempt && current_income <= vat_5_ceiling,
        "VAT_7" => {
            !auto_exempt && current_income > vat_5_ceiling && current_income <= vat_7_ceiling
        }
        "VAT_22" => !auto_exempt,
        other => {
            return Err(PackErr::invalid(
                format_args!("unsupported requested_vat_mode `{other}`").to_string(),
            ));
        }
    };

    if !eligible {
        return Err(PackErr::invalid("income outside signed preset band"));
    }

    let res_jcs = jcs_obj(&[
        ("auto_exempt", JVal::Bool(auto_exempt)),
        ("current_income", wire_money(current_income, ccy)),
        ("eligible", JVal::Bool(true)),
        ("prior_income", wire_money(prior_income, ccy)),
        ("tax_year", JVal::Str(year_key)),
        ("vat_mode", JVal::Str(requested_mode.into())),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "onboarding_eligibility",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
