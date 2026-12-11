//! Pure `#![no_std]` RU Advance VAT 76 coordinator & PP No. 26 line `5b` / col `11a` / col `7a` builders.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, as_obj, jcs_obj, req_arr, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;

/// Verifies settlement VAT CoA roles against signed `.atcp` `coa_profile`.
pub fn verify_settlement_accounts(
    policy: &JObj,
    vat_payable_code: &str,
    ar_advance_vat_code: &str,
    ap_advance_vat_code: &str,
) -> Result<(), PackErr> {
    let coa = req_obj(policy, "coa_profile")?;
    if vat_payable_code != req_str(coa, "vat_payable")?
        || ar_advance_vat_code != req_str(coa, "vat_advance_received")?
        || ap_advance_vat_code != req_str(coa, "vat_advance_issued")?
    {
        return Err(PackErr::new(
            "aifina.ledger.account_role_mismatch",
            "settlement VAT accounts do not match signed RU .atcp coa_profile",
            "Align settlement accounts with policy coa_profile",
        ));
    }
    Ok(())
}

/// Builds canonical RFC 8785 JCS `line_5b_advance_sf_jcs` and formatted `col_11a_advance_sf_line5b`.
pub fn build_line_5b_and_col_11a(
    refs: &[(&str, &str)],
) -> Result<(String, Option<String>), PackErr> {
    if refs.is_empty() {
        return Ok(("[]".into(), None));
    }
    let mut sorted: Vec<(&str, &str)> = Vec::with_capacity(refs.len());
    for &(no, dt) in refs {
        if no.trim().is_empty() || dt.trim().is_empty() {
            return Err(PackErr::new(
                "aifina.tax.invalid_advance_sf_ref",
                "advance SF number and date in line 5b must not be empty",
                "Provide non-empty advance_sf_no and advance_sf_date",
            ));
        }
        sorted.push((no, dt));
    }
    sorted.sort_unstable();
    sorted.dedup();
    let jcs_items: Vec<String> = sorted
        .iter()
        .map(|(no, dt)| {
            jcs_obj(&[
                ("advance_sf_date", JVal::Str((*dt).into())),
                ("advance_sf_no", JVal::Str((*no).into())),
            ])
        })
        .collect();
    let jcs = format!("[{}]", jcs_items.join(","));
    let col_11a = sorted
        .iter()
        .map(|(no, dt)| format!("{no} от {dt}"))
        .collect::<Vec<_>>()
        .join("; ");
    Ok((jcs, Some(col_11a)))
}

/// Builds column `7а` shipment SF reference for seller advance deduction (`KVO 22`).
#[must_use]
pub fn build_col_7a_shipment_ref(shipment_sf_no: &str, shipment_sf_date: &str) -> String {
    format!("{shipment_sf_no} от {shipment_sf_date}")
}

fn req_obj<'a>(obj: &'a JObj, key: &str) -> Result<&'a JObj, PackErr> {
    crate::json::req_obj(obj, key)
}

/// Evaluates `ru.vat.advance_76_line5b` under `aifina:localization@2.0.0`.
pub fn evaluate_line5b(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    if let Some(accs) = facts.get("settlement_accounts") {
        let ao = as_obj(accs, "settlement_accounts")?;
        verify_settlement_accounts(
            policy,
            req_str(ao, "vat_payable")?,
            req_str(ao, "vat_advance_received")?,
            req_str(ao, "vat_advance_issued")?,
        )?;
    }
    let raw_refs = req_arr(facts, "cleared_advance_refs")?;
    let mut refs = Vec::with_capacity(raw_refs.len());
    for v in raw_refs {
        let o = as_obj(v, "cleared_advance_ref")?;
        refs.push((req_str(o, "advance_sf_no")?, req_str(o, "advance_sf_date")?));
    }
    let (line_5b, col_11a) = build_line_5b_and_col_11a(&refs)?;
    let col_7a = build_col_7a_shipment_ref(
        req_str(facts, "shipment_sf_no")?,
        req_str(facts, "shipment_sf_date")?,
    );
    let res_jcs = jcs_obj(&[
        (
            "col_11a_advance_sf_line5b",
            col_11a.map_or(JVal::Null, JVal::Str),
        ),
        ("col_7a_shipment_sf_ref", JVal::Str(col_7a)),
        ("line_5b_advance_sf_jcs", JVal::Str(line_5b)),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "advance_76_line5b",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
