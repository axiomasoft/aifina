//! Pure 2025 <-> 2026 VAT rate transition scenarios (FNS SD-4-3/11802@ & SD-4-3/20667@).
//!
//! Zero hardcoded tax rates or account codes: all rates, KVO, rounding, and CoA codes come from `.atcp`.

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{
    JVal, as_obj, opt_str, parse_json, req_i64, req_minor_str, req_obj, req_str, to_jcs_string,
};
use crate::math::{PackErr, checked_gl_i64, div_rounded_i128, parse_rounding_mode};
use crate::vat::DeltaOut;

/// Canonical reference to an advance invoice (or rate-topup KSF) placed in line 5b / col 11a.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvanceSfRef {
    /// Advance invoice number (`РеквНомерДок`).
    pub advance_sf_no: String,
    /// Advance invoice date (`YYYY-MM-DD`).
    pub advance_sf_date: String,
}

/// Pure result of evaluating one of the 4 statutory rate-transition scenarios.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionOutcome {
    /// Scenario discriminator.
    pub scenario: String,
    /// Shipment VAT computed under the effective rate (`0` for postpay case).
    pub shipment_vat_minor: i64,
    /// Tax-accounting (`NU`) revenue net of VAT.
    pub nu_revenue_minor: i64,
    /// Advance VAT deduction taken from advance contra account.
    pub advance_deduction_minor: i64,
    /// Net additional VAT payable to budget (`shipment_vat - advance_deduction`).
    pub budget_topup_minor: i64,
    /// Residual balance left on advance VAT account after full clearing (strictly `0`).
    pub residual_advance_vat_minor: i64,
    /// Canonical line 5b / col 11a references.
    pub line_5b_refs: Vec<AdvanceSfRef>,
    /// Optional `tax_point_date_override` (used by Case 4 return/UKD to resolve archival rate).
    pub tax_point_date_override: Option<String>,
    /// Buyer sales-book col 14a base under archival rate.
    pub col_14a_pre_change_base_minor: i64,
    /// Buyer sales-book col 17a VAT under archival rate.
    pub col_17a_pre_change_vat_minor: i64,
    /// Emitted canonical ledger deltas.
    pub deltas: Vec<DeltaOut>,
}

impl TransitionOutcome {
    fn empty(scenario: &str) -> Self {
        Self {
            scenario: scenario.to_string(),
            shipment_vat_minor: 0,
            nu_revenue_minor: 0,
            advance_deduction_minor: 0,
            budget_topup_minor: 0,
            residual_advance_vat_minor: 0,
            line_5b_refs: Vec::new(),
            tax_point_date_override: None,
            col_14a_pre_change_base_minor: 0,
            col_17a_pre_change_vat_minor: 0,
            deltas: Vec::new(),
        }
    }
}

/// Evaluates `RU_VAT_TRANSITION` from a prefetched JCS snapshot.
pub fn evaluate_transition(batch_jcs: &str) -> Result<TransitionOutcome, PackErr> {
    let root_val = parse_json(batch_jcs)?;
    let root = as_obj(&root_val, "root")?;
    match req_str(root, "scenario")? {
        "ADVANCE_WITH_RATE_TOPUP" => eval_case1_topup(root),
        "ADVANCE_FIXED_PRICE_NO_TOPUP" => eval_case2_fixed_price(root),
        "SHIPMENT_PRE_CHANGE_POSTPAY" => {
            Ok(TransitionOutcome::empty("SHIPMENT_PRE_CHANGE_POSTPAY"))
        }
        "RETURN_OR_UKD_PRE_CHANGE" => eval_case4_return_ukd(root),
        other => Err(PackErr::invalid(alloc::format!(
            "unknown transition scenario `{other}`"
        ))),
    }
}

/// Runs `RU_VAT_TRANSITION` procedure returning canonical [`DeltaOut`] entries.
pub fn run_procedure(batch_jcs: &str) -> Result<Vec<DeltaOut>, PackErr> {
    Ok(evaluate_transition(batch_jcs)?.deltas)
}

fn delta(kind: &str, base: i64, tax: i64, acc: String, tag: &str, meta: String) -> DeltaOut {
    DeltaOut {
        entry_kind: kind.to_string(),
        sign: 1,
        base_minor: base,
        tax_minor: tax,
        gl_account_code: Some(acc),
        tags: vec![(tag.to_string(), 1)],
        metadata_json: meta,
    }
}

fn eval_case1_topup(root: &BTreeMap<String, JVal>) -> Result<TransitionOutcome, PackErr> {
    let orig_gross = req_minor_str(root, "orig_advance_gross_minor")?;
    let orig_vat = req_minor_str(root, "orig_advance_vat_minor")?;
    let topup_tax = req_minor_str(root, "topup_tax_minor")?;
    if orig_gross <= 0 || orig_vat < 0 || orig_vat > orig_gross || topup_tax <= 0 {
        return Err(PackErr::invalid("invalid case 1 topup amounts"));
    }
    let coa = req_obj(root, "coa_profile")?;
    let acc_adv = req_str(coa, "vat_advance_received")?.to_string();
    let acc_pay = req_str(coa, "vat_payable")?.to_string();
    let refs = vec![
        AdvanceSfRef {
            advance_sf_no: req_str(root, "orig_advance_sf_no")?.to_string(),
            advance_sf_date: req_str(root, "orig_advance_sf_date")?.to_string(),
        },
        AdvanceSfRef {
            advance_sf_no: req_str(root, "topup_ksf_no")?.to_string(),
            advance_sf_date: req_str(root, "topup_ksf_date")?.to_string(),
        },
    ];
    let total_vat = orig_vat
        .checked_add(topup_tax)
        .ok_or_else(|| PackErr::invalid("ovf"))?;
    let nu_revenue = orig_gross
        .checked_sub(orig_vat)
        .ok_or_else(|| PackErr::invalid("ovf"))?;
    let total_gross = orig_gross
        .checked_add(topup_tax)
        .ok_or_else(|| PackErr::invalid("ovf"))?;
    let refs_jcs = serialize_refs(&refs);
    let deltas = vec![
        delta(
            "TAX_ADVANCE",
            topup_tax,
            topup_tax,
            acc_adv,
            "RU:VAT:S3:L070:TAX",
            make_meta(&[
                ("scenario", JVal::Str("ADVANCE_WITH_RATE_TOPUP".to_string())),
                ("invoice_kind", JVal::Str("RATE_TOPUP_KSF".to_string())),
                (
                    "kvo_code",
                    JVal::Str(req_str(root, "kvo_advance")?.to_string()),
                ),
                ("topup_tax_minor", JVal::Str(topup_tax.to_string())),
                ("new_open_vat_minor", JVal::Str(total_vat.to_string())),
            ]),
        ),
        delta(
            "TAX_OUTPUT",
            nu_revenue,
            total_vat,
            acc_pay.clone(),
            "RU:VAT:S3:L010:TAX",
            make_meta(&[
                ("scenario", JVal::Str("ADVANCE_WITH_RATE_TOPUP".to_string())),
                (
                    "kvo_code",
                    JVal::Str(req_str(root, "kvo_shipment")?.to_string()),
                ),
                ("nu_revenue_minor", JVal::Str(nu_revenue.to_string())),
                ("line_5b_advance_sf_jcs", JVal::Str(refs_jcs.clone())),
                ("residual_advance_vat_minor", JVal::Str("0".to_string())),
            ]),
        ),
        delta(
            "TAX_INPUT",
            total_gross,
            total_vat,
            acc_pay,
            "RU:VAT:S3:L170:TAX",
            make_meta(&[
                ("scenario", JVal::Str("ADVANCE_WITH_RATE_TOPUP".to_string())),
                (
                    "kvo_code",
                    JVal::Str(req_str(root, "kvo_advance_deduction")?.to_string()),
                ),
                ("line_5b_advance_sf_jcs", JVal::Str(refs_jcs)),
                ("residual_advance_vat_minor", JVal::Str("0".to_string())),
            ]),
        ),
    ];
    Ok(TransitionOutcome {
        shipment_vat_minor: total_vat,
        nu_revenue_minor: nu_revenue,
        advance_deduction_minor: total_vat,
        line_5b_refs: refs,
        deltas,
        ..TransitionOutcome::empty("ADVANCE_WITH_RATE_TOPUP")
    })
}

fn eval_case2_fixed_price(root: &BTreeMap<String, JVal>) -> Result<TransitionOutcome, PackErr> {
    let gross = req_minor_str(root, "shipment_gross_minor")?;
    let open_vat = req_minor_str(root, "open_advance_vat_minor")?;
    let rate_num = req_i64(root, "new_calc_rate_num")?;
    let rate_den = req_i64(root, "new_calc_rate_den")?;
    let rm = parse_rounding_mode(req_str(root, "rounding_mode")?)?;
    if gross <= 0 || open_vat < 0 || open_vat > gross || rate_num < 0 || rate_den <= 0 {
        return Err(PackErr::invalid("invalid case 2 fixed-price inputs"));
    }
    let acc_pay = req_str(req_obj(root, "coa_profile")?, "vat_payable")?.to_string();
    let prod = i128::from(gross)
        .checked_mul(i128::from(rate_num))
        .ok_or_else(|| PackErr::invalid("shipment vat overflow"))?;
    let shipment_vat = checked_gl_i64(div_rounded_i128(prod, i128::from(rate_den), rm)?, "vat")?;
    let nu_revenue = gross
        .checked_sub(shipment_vat)
        .ok_or_else(|| PackErr::invalid("ovf"))?;
    let budget_topup = shipment_vat
        .checked_sub(open_vat)
        .ok_or_else(|| PackErr::invalid("ovf"))?;
    let refs = vec![AdvanceSfRef {
        advance_sf_no: req_str(root, "orig_advance_sf_no")?.to_string(),
        advance_sf_date: req_str(root, "orig_advance_sf_date")?.to_string(),
    }];
    let refs_jcs = serialize_refs(&refs);
    let deltas = vec![
        delta(
            "TAX_OUTPUT",
            nu_revenue,
            shipment_vat,
            acc_pay.clone(),
            "RU:VAT:S3:L010:TAX",
            make_meta(&[
                (
                    "scenario",
                    JVal::Str("ADVANCE_FIXED_PRICE_NO_TOPUP".to_string()),
                ),
                (
                    "kvo_code",
                    JVal::Str(req_str(root, "kvo_shipment")?.to_string()),
                ),
                ("nu_revenue_minor", JVal::Str(nu_revenue.to_string())),
                ("budget_topup_minor", JVal::Str(budget_topup.to_string())),
                ("residual_advance_vat_minor", JVal::Str("0".to_string())),
                ("line_5b_advance_sf_jcs", JVal::Str(refs_jcs.clone())),
            ]),
        ),
        delta(
            "TAX_INPUT",
            gross,
            open_vat,
            acc_pay,
            "RU:VAT:S3:L170:TAX",
            make_meta(&[
                (
                    "scenario",
                    JVal::Str("ADVANCE_FIXED_PRICE_NO_TOPUP".to_string()),
                ),
                (
                    "kvo_code",
                    JVal::Str(req_str(root, "kvo_advance_deduction")?.to_string()),
                ),
                ("line_5b_advance_sf_jcs", JVal::Str(refs_jcs)),
                ("residual_advance_vat_minor", JVal::Str("0".to_string())),
            ]),
        ),
    ];
    Ok(TransitionOutcome {
        shipment_vat_minor: shipment_vat,
        nu_revenue_minor: nu_revenue,
        advance_deduction_minor: open_vat,
        budget_topup_minor: budget_topup,
        line_5b_refs: refs,
        deltas,
        ..TransitionOutcome::empty("ADVANCE_FIXED_PRICE_NO_TOPUP")
    })
}

fn eval_case4_return_ukd(root: &BTreeMap<String, JVal>) -> Result<TransitionOutcome, PackErr> {
    let delta_gross = req_minor_str(root, "delta_gross_minor")?;
    let rate_num = req_i64(root, "orig_calc_rate_num")?;
    let rate_den = req_i64(root, "orig_calc_rate_den")?;
    let rm = parse_rounding_mode(req_str(root, "rounding_mode")?)?;
    let orig_date = req_str(root, "orig_shipment_date")?.to_string();
    let actor_side = req_str(root, "actor_side")?;
    let acc_pay = req_str(req_obj(root, "coa_profile")?, "vat_payable")?.to_string();
    let pre_cols = opt_str(root, "pre_change_cols_required")? != Some("false");
    if delta_gross == 0 || rate_num < 0 || rate_den <= 0 {
        return Err(PackErr::invalid("invalid case 4 UKD/return inputs"));
    }
    let prod = i128::from(delta_gross)
        .checked_mul(i128::from(rate_num))
        .ok_or_else(|| PackErr::invalid("ukd vat overflow"))?;
    let delta_vat = checked_gl_i64(
        div_rounded_i128(prod, i128::from(rate_den), rm)?,
        "delta_vat",
    )?;
    let delta_base = delta_gross
        .checked_sub(delta_vat)
        .ok_or_else(|| PackErr::invalid("ovf"))?;
    let (abs_base, abs_vat) = (delta_base.abs(), delta_vat.abs());
    let (kind, tag, c14, c17) = match (actor_side, delta_gross < 0) {
        ("SELLER", true) => ("TAX_INPUT", "RU:VAT:S3:L120:TAX", 0, 0),
        ("SELLER", false) => ("TAX_OUTPUT", "RU:VAT:S3:L010:TAX", 0, 0),
        ("BUYER", true) if pre_cols => ("TAX_OUTPUT", "RU:VAT:S3:L080:TAX", abs_base, abs_vat),
        ("BUYER", true) => ("TAX_OUTPUT", "RU:VAT:S3:L080:TAX", 0, 0),
        ("BUYER", false) => ("TAX_INPUT", "RU:VAT:S3:L120:TAX", 0, 0),
        _ => return Err(PackErr::invalid("actor_side must be SELLER or BUYER")),
    };
    let meta = make_meta(&[
        (
            "scenario",
            JVal::Str("RETURN_OR_UKD_PRE_CHANGE".to_string()),
        ),
        ("actor_side", JVal::Str(actor_side.to_string())),
        (
            "kvo_code",
            JVal::Str(req_str(root, "kvo_code")?.to_string()),
        ),
        ("tax_point_date_override", JVal::Str(orig_date.clone())),
        ("col_14a_pre2026_base_minor", JVal::Str(c14.to_string())),
        ("col_17a_pre2026_vat20_minor", JVal::Str(c17.to_string())),
    ]);
    Ok(TransitionOutcome {
        shipment_vat_minor: delta_vat,
        nu_revenue_minor: delta_base,
        budget_topup_minor: delta_vat,
        tax_point_date_override: Some(orig_date),
        col_14a_pre_change_base_minor: c14,
        col_17a_pre_change_vat_minor: c17,
        deltas: vec![delta(kind, abs_base, abs_vat, acc_pay, tag, meta)],
        ..TransitionOutcome::empty("RETURN_OR_UKD_PRE_CHANGE")
    })
}

fn serialize_refs(refs: &[AdvanceSfRef]) -> String {
    let items = refs
        .iter()
        .map(|r| {
            JVal::Object(BTreeMap::from([
                (
                    "advanceSfDate".to_string(),
                    JVal::Str(r.advance_sf_date.clone()),
                ),
                (
                    "advanceSfNo".to_string(),
                    JVal::Str(r.advance_sf_no.clone()),
                ),
            ]))
        })
        .collect();
    to_jcs_string(&JVal::Array(items))
}

fn make_meta(entries: &[(&str, JVal)]) -> String {
    to_jcs_string(&JVal::Object(
        entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect(),
    ))
}
