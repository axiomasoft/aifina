//! Pure `#![no_std]` advance rebooking validator & replacement purchase-book planner.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::vat::codec::{validate_advance_clear, wire_money};

/// Evaluates `ru.vat.advance_rebooking` under `aifina:localization@2.0.0`.
pub fn evaluate_rebooking(
    req: &BatchEvalRequest,
    _policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let orig_fu = req_str(facts, "orig_filing_unit_id")?;
    let repl_fu = req_str(facts, "replacement_filing_unit_id")?;
    if orig_fu != repl_fu {
        return Err(PackErr::new(
            "aifina.tax.settlement_allocation_mismatch",
            "replacement advance belongs to a different filing unit",
            "Rebook within the same filing_unit_id",
        ));
    }
    let ccy = req_str(facts, "currency")?;
    let party_id = req_str(facts, "party_id")?;
    let row_party = req_str(facts, "replacement_party_id")?;
    let open_vat = req_minor_str(req_obj(facts, "replacement_open_vat")?, "minor")?;
    let gross = req_minor_str(req_obj(facts, "replacement_gross")?, "minor")?;
    let vat = req_minor_str(req_obj(facts, "replacement_vat")?, "minor")?;

    let remaining = validate_advance_clear(party_id, row_party, ccy, ccy, open_vat, vat)?;
    let base = gross
        .checked_sub(vat)
        .ok_or_else(|| PackErr::invalid("replacement base underflow"))?;
    if base < 0 {
        return Err(PackErr::invalid("replacement gross < vat"));
    }

    let rate_code = req_str(facts, "vat_rate_code")?;
    let res_jcs = jcs_obj(&[
        ("book_kind", JVal::Str("PURCHASE".into())),
        ("remaining_open_vat", wire_money(remaining, ccy)),
        ("replacement_base", wire_money(base, ccy)),
        ("replacement_gross", wire_money(gross, ccy)),
        ("replacement_vat", wire_money(vat, ccy)),
        ("vat_rate_code", JVal::Str(rate_code.into())),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "advance_rebooking",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
