//! Municipal tourist tax (4-state `TerritoryCoverageState`, daily floor even at 0%)
//! and corporate property/transport/land tax verification (425-FZ KND 1110355 suppression from 2027).

#![forbid(unsafe_code)]

use alloc::{format, string::ToString, vec, vec::Vec};

use crate::json::{JVal, as_obj, jcs_obj, opt_str, parse_json, req_i64, req_obj, req_str};
use crate::math::PackErr;
use crate::osno::{
    add_i64, attr_i64, coa_role, make_delta, money_field, mul_div, mul_div2, opt_i64,
    parse_iso_date, policy_obj, policy_rm, sub_i64, wire_money,
};
use crate::vat::DeltaOut;

/// Evaluates `RU_TOURIST_TAX` with 4-state `TerritoryCoverageState` and daily floor (`rate_num == 0` included).
pub fn run_tourist_tax(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let root = parse_json(snapshot)?;
    let batch = as_obj(&root, "batch")?;
    let catalog = req_obj(batch, "catalog_attrs")?;
    let pol = policy_obj(batch, "tourist")?;
    let (ccy, rm, den) = (
        req_str(pol, "currency")?,
        policy_rm(pol, "rounding_mode")?,
        attr_i64(pol, "rate_den")?,
    );
    let min_daily = attr_i64(pol, "min_amount_minor")?;
    let checkout_yr = attr_i64(pol, "checkout_tax_point_from_year")?;

    let territory = req_str(batch, "territory_code")?;
    let state = match req_obj(batch, "coverage_registry")?.get(territory) {
        Some(JVal::Str(s)) => s.as_str(),
        None | Some(JVal::Null) => "UnverifiedNoPackCoverage",
        _ => return Err(PackErr::invalid("invalid coverage_registry entry")),
    };
    let acc = coa_role(batch, "tourist_tax_payable")?;
    let year = req_i64(batch, "tax_year")?;

    match state {
        "VerifiedNotIntroduced" => Ok(vec![make_delta(
            "TREASURY_LIABILITY",
            0,
            0,
            acc,
            None,
            jcs_obj(&[
                ("coverage_state", JVal::Str(state.into())),
                ("declaration_required", JVal::Bool(false)),
                ("tax_amount", wire_money(0, ccy)),
                ("territory_code", JVal::Str(territory.into())),
            ]),
        )]),
        "UnverifiedNoPackCoverage" => Err(PackErr::new(
            "aifina.tax.territory_unverified_no_pack_coverage",
            format!("territory `{territory}` has no verified regional pack coverage"),
            "Install regional .atcp overlay or verify municipality rate",
        )),
        "ConditionalExemption" => {
            let doc = opt_str(batch, "exemption_evidence_doc_ref")?
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    PackErr::new(
                        "aifina.tax.exemption_evidence_required",
                        format!("conditional exemption in `{territory}` requires evidence"),
                        "Attach exemption_evidence_doc_ref under Art. 418.4 NK RF",
                    )
                })?;
            Ok(vec![make_delta(
                "TREASURY_LIABILITY",
                0,
                0,
                acc,
                Some("RU:TOURIST:1153008:EXEMPT"),
                jcs_obj(&[
                    ("coverage_state", JVal::Str(state.into())),
                    ("declaration_required", JVal::Bool(true)),
                    ("exemption_evidence_doc_ref", JVal::Str(doc.into())),
                    ("tax_amount", wire_money(0, ccy)),
                    ("territory_code", JVal::Str(territory.into())),
                ]),
            )])
        }
        "VerifiedRateActive" => {
            let max_rate = attr_i64(
                req_obj(req_obj(catalog, "tourist_year_cap")?, &year.to_string())?,
                "max_rate_num",
            )?;
            let (rate_num, days) = (req_i64(batch, "rate_num")?, req_i64(batch, "stay_days")?);
            if rate_num < 0 || rate_num > max_rate || days <= 0 {
                return Err(PackErr::invalid(
                    "tourist rate_num exceeds year cap or stay_days <= 0",
                ));
            }
            let stay_net = if batch.contains_key("stay_net_ex_vat") {
                money_field(batch, "stay_net_ex_vat", ccy)?
            } else {
                let (gross, vn, vd) = (
                    money_field(batch, "stay_gross", ccy)?,
                    opt_i64(batch, "vat_rate_num", 0)?,
                    opt_i64(batch, "vat_rate_den", den)?,
                );
                if vn < 0 || vd <= 0 {
                    return Err(PackErr::invalid("invalid VAT stripping ratio"));
                }
                mul_div(
                    gross,
                    vd,
                    add_i64(vd, vn, "vat_denom")?,
                    rm,
                    "stay_net_ex_vat",
                )?
            };
            let floor = mul_div(min_daily, days, 1, rm, "tourist_floor")?;
            let rate_tax = mul_div(stay_net.abs(), rate_num, den, rm, "tourist_rate_tax")?;
            let signed = if stay_net == 0 {
                0
            } else {
                rate_tax.max(floor) * stay_net.signum()
            };
            let tp = if year >= checkout_yr {
                "CHECKOUT_DATE"
            } else {
                "FULL_SETTLEMENT_DATE"
            };
            Ok(vec![make_delta(
                "TREASURY_LIABILITY",
                stay_net,
                signed,
                acc,
                Some("RU:TOURIST:1153008:TAX"),
                jcs_obj(&[
                    ("coverage_state", JVal::Str(state.into())),
                    ("declaration_required", JVal::Bool(true)),
                    (
                        "floor_applied",
                        JVal::Bool(stay_net != 0 && floor >= rate_tax),
                    ),
                    ("floor_total", wire_money(floor, ccy)),
                    ("rate_num", JVal::Int(rate_num)),
                    ("rate_tax", wire_money(rate_tax, ccy)),
                    ("stay_days", JVal::Int(days)),
                    ("stay_net", wire_money(stay_net, ccy)),
                    ("tax_amount", wire_money(signed, ccy)),
                    ("tax_point_policy", JVal::Str(tp.into())),
                    ("territory_code", JVal::Str(territory.into())),
                ]),
            )])
        }
        other => Err(PackErr::invalid(format!(
            "unknown TerritoryCoverageState `{other}`"
        ))),
    }
}

/// Evaluates `RU_CORP_PROPERTY_VERIFY`: quarterly/annual check, FNS reconciliation, `1110355` suppression.
pub fn run_corp_property_verify(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let root = parse_json(snapshot)?;
    let batch = as_obj(&root, "batch")?;
    let pol = policy_obj(batch, "corp_property")?;
    let (ccy, rm) = (req_str(pol, "currency")?, policy_rm(pol, "rounding_mode")?);
    let period_date = req_str(batch, "period_date")?;
    let suppress_from = req_str(pol, "suppress_1110355_from")?;
    parse_iso_date(period_date)?;
    parse_iso_date(suppress_from)?;

    let tax_kind = req_str(batch, "tax_kind")?;
    let coa_key = match tax_kind {
        "PROPERTY_CADASTRAL" => "corp_property_tax_payable",
        "TRANSPORT" => "corp_transport_tax_payable",
        "LAND" => "corp_land_tax_payable",
        other => return Err(PackErr::invalid(format!("unknown corp tax_kind `{other}`"))),
    };
    let base = money_field(batch, "cadastral_or_base", ccy)?;
    let (rn, rd, fn_, fd) = (
        req_i64(batch, "rate_num")?,
        req_i64(batch, "rate_den")?,
        req_i64(batch, "period_fraction_num")?,
        req_i64(batch, "period_fraction_den")?,
    );
    if base < 0 || rn < 0 || rd <= 0 || fn_ <= 0 || fd <= 0 {
        return Err(PackErr::invalid(
            "invalid corporate property tax parameters",
        ));
    }
    let local_tax = mul_div2(base, rn, fn_, rd, fd, rm, "corp_property_tax")?;
    let fns_diff = match batch.get("fns_message_tax") {
        None | Some(JVal::Null) => JVal::Null,
        Some(_) => wire_money(
            sub_i64(
                money_field(batch, "fns_message_tax", ccy)?,
                local_tax,
                "fns_diff",
            )?,
            ccy,
        ),
    };
    Ok(vec![make_delta(
        "TREASURY_LIABILITY",
        base,
        local_tax,
        coa_role(batch, coa_key)?,
        Some("RU:PROP:VERIFY:TAX"),
        jcs_obj(&[
            (
                "advance_due_dates",
                JVal::Str(req_str(pol, "advance_due_dates")?.into()),
            ),
            (
                "annual_due_date",
                JVal::Str(req_str(pol, "annual_due_date")?.into()),
            ),
            ("fns_discrepancy", fns_diff),
            ("local_tax", wire_money(local_tax, ccy)),
            ("period_date", JVal::Str(period_date.into())),
            (
                "suppress_knd_1110355",
                JVal::Bool(period_date >= suppress_from),
            ),
            ("tax_kind", JVal::Str(tax_kind.into())),
        ]),
    )])
}
