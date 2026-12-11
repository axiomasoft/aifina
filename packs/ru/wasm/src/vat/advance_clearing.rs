//! Pure `#![no_std]` advance clearing validator and FIFO allocation planner.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::json::{JObj, JVal, as_obj, jcs_obj, req_arr, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::vat::codec::{validate_advance_clear, wire_money};
use crate::vat::vat_books_1137_service::vat_period_for_date;

/// Evaluates `ru.vat.advance_clearing` under `aifina:localization@2.0.0`.
pub fn evaluate_clearing(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let vat_pol = req_obj(policy, "vat")?;
    let kvo_cat = req_obj(vat_pol, "kvo_catalog")?;
    let adv_kvo = req_str(vat_pol, "advance_deduction_kvo")?;
    if !kvo_cat.contains_key(adv_kvo) {
        return Err(PackErr::invalid("missing advance_deduction_kvo in policy"));
    }

    let party_id = req_str(facts, "party_id")?;
    let ccy = req_str(facts, "currency")?;
    let shipment_date = req_str(facts, "shipment_date")?;
    let vat_period = vat_period_for_date(shipment_date)?;
    let legs = req_arr(facts, "clearing_legs")?;
    if legs.is_empty() {
        return Err(PackErr::invalid("clearing_legs must not be empty"));
    }

    let mut items = Vec::with_capacity(legs.len());
    let mut total_cleared: i64 = 0;

    for (idx, leg_val) in legs.iter().enumerate() {
        let leg = as_obj(leg_val, "clearing_leg")?;
        let row_party = req_str(leg, "row_party_id")?;
        let row_ccy = req_str(leg, "row_currency")?;
        let open_vat = req_minor_str(req_obj(leg, "open_vat")?, "minor")?;
        let clear_vat = req_minor_str(req_obj(leg, "clear_vat")?, "minor")?;
        let remaining =
            validate_advance_clear(party_id, row_party, ccy, row_ccy, open_vat, clear_vat)?;
        total_cleared = total_cleared
            .checked_add(clear_vat)
            .ok_or_else(|| PackErr::invalid("total cleared VAT overflow"))?;
        let invoice_id = req_str(leg, "advance_invoice_id")?;
        let res_jcs = jcs_obj(&[
            ("advance_deduction_kvo", JVal::Str(adv_kvo.into())),
            ("advance_invoice_id", JVal::Str(invoice_id.into())),
            ("cleared_vat", wire_money(clear_vat, ccy)),
            ("remaining_open_vat", wire_money(remaining, ccy)),
            ("vat_period", JVal::Str(vat_period.clone())),
        ]);
        items.push(trace_item(
            &req.operation_code,
            &req.effective_date,
            format!("leg_{idx}"),
            res_jcs,
        ));
    }

    let summary = jcs_obj(&[
        ("leg_count", JVal::Str(items.len().to_string())),
        ("total_cleared_vat", wire_money(total_cleared, ccy)),
        ("vat_period", JVal::Str(vat_period)),
    ]);
    Ok((items, summary))
}
