//! Pure `#![no_std]` operational book projection planners for advance receipt (`ADVANCE_ASCHF` / `RATE_TOPUP_KSF`)
//! and shipment advance clearing (`SHIPMENT_UPD1`, line `5b`, col `11a`, col `7a`).

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, as_obj, jcs_obj, opt_str, req_arr, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::vat::advance_vat_76_coordinator::{
    build_col_7a_shipment_ref, build_line_5b_and_col_11a,
};
use crate::vat::codec::wire_money;
use crate::vat::vat_books_1137_service::vat_period_for_date;

fn require_kvo(policy: &JObj, code: &str) -> Result<String, PackErr> {
    let vat_pol = req_obj(policy, "vat")?;
    let kvo_cat = req_obj(vat_pol, "kvo_catalog")?;
    let entry = kvo_cat.get(code).ok_or_else(|| {
        PackErr::new(
            "aifina.tax.invalid_kvo",
            format!("KVO `{code}` missing from signed policy"),
            "Use a valid KVO code from policy_snapshot_json",
        )
    })?;
    let obj = as_obj(entry, "kvo_entry")?;
    Ok(req_str(obj, "book")?.into())
}

fn require_shipment_sales_kvo(policy: &JObj, code: &str) -> Result<(), PackErr> {
    let vat_pol = req_obj(policy, "vat")?;
    let expected = req_str(vat_pol, "shipment_sales_kvo")?;
    let book = require_kvo(policy, code)?;
    if code != expected || !matches!(book.as_str(), "SALES" | "BOTH") {
        return Err(PackErr::invalid(format!(
            "shipment requires sales KVO `{expected}`"
        )));
    }
    Ok(())
}

fn sales_rate_bucket(rate_code: &str, net: i64, vat: i64, ccy: &str) -> Result<JObj, PackErr> {
    let z = wire_money(0, ccy);
    let mut obj = JObj::from([
        ("base_0".into(), z.clone()),
        ("base_10".into(), z.clone()),
        ("base_22".into(), z.clone()),
        ("base_5".into(), z.clone()),
        ("base_7".into(), z.clone()),
        ("col_14a_pre2026_base".into(), z.clone()),
        ("col_17a_pre2026_vat20".into(), z.clone()),
        ("vat_10".into(), z.clone()),
        ("vat_22".into(), z.clone()),
        ("vat_5".into(), z.clone()),
        ("vat_7".into(), z),
    ]);
    let head = rate_code.split('/').next().unwrap_or(rate_code);
    match head {
        "22" => {
            obj.insert("base_22".into(), wire_money(net, ccy));
            obj.insert("vat_22".into(), wire_money(vat, ccy));
        }
        "10" => {
            obj.insert("base_10".into(), wire_money(net, ccy));
            obj.insert("vat_10".into(), wire_money(vat, ccy));
        }
        "7" => {
            obj.insert("base_7".into(), wire_money(net, ccy));
            obj.insert("vat_7".into(), wire_money(vat, ccy));
        }
        "5" => {
            obj.insert("base_5".into(), wire_money(net, ccy));
            obj.insert("vat_5".into(), wire_money(vat, ccy));
        }
        "0" | "WITHOUT_VAT" => {
            obj.insert("base_0".into(), wire_money(net, ccy));
        }
        "20" => {
            obj.insert("col_14a_pre2026_base".into(), wire_money(net, ccy));
            obj.insert("col_17a_pre2026_vat20".into(), wire_money(vat, ccy));
        }
        other => {
            return Err(PackErr::new(
                "aifina.tax.invalid_vat_rate_code",
                format!("unsupported VAT rate `{other}`"),
                "Provide canonical RU VAT rate code",
            ));
        }
    }
    Ok(obj)
}

/// Evaluates `ru.vat.advance_open_books` under `aifina:localization@2.0.0`.
pub fn evaluate_open_books(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let kvo_code = req_str(facts, "kvo_code")?;
    let _ = require_kvo(policy, kvo_code)?;

    let gross_obj = req_obj(facts, "gross")?;
    let vat_obj = req_obj(facts, "vat")?;
    let ccy = req_str(gross_obj, "currency")?;
    if req_str(vat_obj, "currency")? != ccy {
        return Err(PackErr::invalid("gross/vat currency mismatch"));
    }
    let gross = req_minor_str(gross_obj, "minor")?;
    let vat = req_minor_str(vat_obj, "minor")?;
    let net = gross
        .checked_sub(vat)
        .ok_or_else(|| PackErr::invalid("net underflow"))?;

    let invoice_date = req_str(facts, "invoice_date")?;
    let vat_period = vat_period_for_date(invoice_date)?;
    let rate_code = req_str(facts, "vat_rate_code")?;
    let buckets = sales_rate_bucket(rate_code, net, vat, ccy)?;

    let res_jcs = jcs_obj(&[
        ("buckets", JVal::Object(buckets)),
        (
            "invoice_kind",
            JVal::Str(req_str(facts, "invoice_kind")?.into()),
        ),
        ("kvo_code", JVal::Str(kvo_code.into())),
        ("ledger_kind", JVal::Str("RECEIVED_76AV".into())),
        ("net", wire_money(net, ccy)),
        ("open_vat", wire_money(vat, ccy)),
        ("sheet_kind", JVal::Str("main".into())),
        ("supplement_no", JVal::Str("0".into())),
        ("vat", wire_money(vat, ccy)),
        ("vat_period", JVal::Str(vat_period.clone())),
        ("vat_rate_code", JVal::Str(rate_code.into())),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "advance_open_books",
        res_jcs,
    );
    let summary = jcs_obj(&[("vat_period", JVal::Str(vat_period))]);
    Ok((vec![item], summary))
}

/// Evaluates `ru.vat.advance_clear_books` under `aifina:localization@2.0.0`.
pub fn evaluate_clear_books(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let sales_kvo = req_str(facts, "sales_kvo")?;
    let adv_kvo = req_str(facts, "advance_deduction_kvo")?;
    require_shipment_sales_kvo(policy, sales_kvo)?;
    let _ = require_kvo(policy, adv_kvo)?;

    let gross_obj = req_obj(facts, "shipment_gross")?;
    let vat_obj = req_obj(facts, "shipment_vat")?;
    let ded_obj = req_obj(facts, "advance_deducted_vat")?;
    let ccy = req_str(gross_obj, "currency")?;
    if req_str(vat_obj, "currency")? != ccy || req_str(ded_obj, "currency")? != ccy {
        return Err(PackErr::invalid("shipment/advance currency mismatch"));
    }
    let gross = req_minor_str(gross_obj, "minor")?;
    let vat = req_minor_str(vat_obj, "minor")?;
    let ded_vat = req_minor_str(ded_obj, "minor")?;
    let net = gross
        .checked_sub(vat)
        .ok_or_else(|| PackErr::invalid("shipment net underflow"))?;

    let raw_refs = req_arr(facts, "cleared_advance_refs")?;
    let mut refs = Vec::with_capacity(raw_refs.len());
    for v in raw_refs {
        let o = as_obj(v, "cleared_advance_ref")?;
        refs.push((req_str(o, "advance_sf_no")?, req_str(o, "advance_sf_date")?));
    }
    let (line_5b, col_11a) = build_line_5b_and_col_11a(&refs)?;
    let sf_no = req_str(facts, "shipment_sf_no")?;
    let sf_date = req_str(facts, "shipment_sf_date")?;
    let col_7a = build_col_7a_shipment_ref(sf_no, sf_date);
    let vat_period = vat_period_for_date(sf_date)?;
    let rate_code = req_str(facts, "shipment_vat_rate_code")?;
    let buckets = sales_rate_bucket(rate_code, net, vat, ccy)?;

    let has_purchase_row = ded_vat > 0;
    let res_jcs = jcs_obj(&[
        ("advance_deduction_kvo", JVal::Str(adv_kvo.into())),
        ("buckets", JVal::Object(buckets)),
        (
            "col_11a_advance_sf_line5b",
            col_11a.map_or(JVal::Null, JVal::Str),
        ),
        ("col_7a_shipment_sf_ref", JVal::Str(col_7a)),
        ("deductible_vat", wire_money(ded_vat, ccy)),
        ("has_purchase_row", JVal::Bool(has_purchase_row)),
        ("line_5b_advance_sf_jcs", JVal::Str(line_5b)),
        ("net", wire_money(net, ccy)),
        (
            "primary_advance_invoice_id",
            JVal::Str(
                opt_str(facts, "primary_advance_invoice_id")?
                    .unwrap_or("")
                    .into(),
            ),
        ),
        ("sales_kvo", JVal::Str(sales_kvo.into())),
        ("vat_period", JVal::Str(vat_period.clone())),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "advance_clear_books",
        res_jcs,
    );
    let summary = jcs_obj(&[
        ("has_purchase_row", JVal::Bool(has_purchase_row)),
        ("vat_period", JVal::Str(vat_period)),
    ]);
    Ok((vec![item], summary))
}
