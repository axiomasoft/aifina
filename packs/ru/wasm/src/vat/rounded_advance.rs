//! Pure `#![no_std]` rounded-zero advance capture validator and net/VAT/gross calculator.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, req_bool, req_i64, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::{PackErr, checked_gl_i64, div_rounded_i128, parse_rounding_mode};
use crate::vat::codec::{rate_code_from_rule, wire_money};
use crate::vat::vat_books_1137_service::vat_period_for_date;

/// Evaluates `ru.vat.rounded_advance` under `aifina:localization@2.0.0`.
pub fn evaluate_rounded_advance(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let fact_type = req_str(facts, "fact_type")?;
    let taxability = req_str(facts, "taxability_class")?;
    let price_includes_vat = req_bool(facts, "price_includes_vat")?;
    let gross_obj = req_obj(facts, "gross")?;
    let ccy = req_str(gross_obj, "currency")?;
    let gross = req_minor_str(gross_obj, "minor")?;

    if fact_type != "PaymentCaptured"
        || taxability != "STANDARD_TAXABLE"
        || !price_includes_vat
        || gross <= 0
    {
        return Err(PackErr::new(
            "aifina.tax.settlement_allocation_mismatch",
            "capture scope, fact_type, or taxable classification differs",
            "Rounded advance requires PaymentCaptured, STANDARD_TAXABLE, price_includes_vat=true, gross > 0",
        ));
    }

    let vat_pol = req_obj(policy, "vat")?;
    let kvo_code = req_str(vat_pol, "advance_receipt_kvo")?;
    let rate_num = req_i64(facts, "rate_num")?;
    let rate_den = req_i64(facts, "rate_den")?;
    let rm = parse_rounding_mode(req_str(facts, "rounding_mode")?)?;
    let rule_code = req_str(facts, "rule_code")?;
    let vat_rate_code = rate_code_from_rule(Some((rule_code, rate_num, rate_den)))?;

    let vat = checked_gl_i64(
        div_rounded_i128(
            i128::from(gross) * i128::from(rate_num),
            i128::from(rate_den),
            rm,
        )?,
        "advance_vat",
    )?;
    let net = gross
        .checked_sub(vat)
        .ok_or_else(|| PackErr::invalid("advance net underflow"))?;
    let economic_date = req_str(facts, "economic_date")?;
    let vat_period = vat_period_for_date(economic_date)?;

    let res_jcs = jcs_obj(&[
        ("gross", wire_money(gross, ccy)),
        ("invoice_kind", JVal::Str("ADVANCE_ASCHF".into())),
        ("kvo_code", JVal::Str(kvo_code.into())),
        ("net", wire_money(net, ccy)),
        ("vat", wire_money(vat, ccy)),
        ("vat_period", JVal::Str(vat_period)),
        ("vat_rate_code", JVal::Str(vat_rate_code)),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "rounded_advance",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
