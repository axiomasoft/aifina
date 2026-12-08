//! Pure Art. 161 & 174.2 tax agent VAT calculation (all taxpayer regimes, 0 hardcoded rates/KVO).

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{
    JVal, as_obj, opt_str, parse_json, req_bool, req_i64, req_minor_str, req_obj, req_str,
    to_jcs_string,
};
use crate::math::{PackErr, checked_gl_i64, div_rounded_i128, parse_rounding_mode};
use crate::vat::DeltaOut;

/// Result of evaluating a tax-agent VAT obligation under Art. 161 / 174.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaxAgentOutcome {
    /// Operation category (`STATE_RENT_OR_FOREIGN` or `SCRAP_HIDES_PAPER_COPPER_P8`).
    pub operation_kind: String,
    /// Taxpayer regime (including `OSNO`, `USN_EXEMPT_145`, `USN_SPECIAL_LOWER`, `USN_SPECIAL_HIGHER`).
    pub taxpayer_regime: String,
    /// Date basis (`payment`, `advance`, or `shipment`).
    pub date_basis: String,
    /// Effective tax point date (`YYYY-MM-DD`).
    pub tax_point_date: String,
    /// Computed agent VAT in minor units.
    pub vat_minor: i64,
    /// Deductible VAT (`vat_minor` if `has_deduction_right`, else `0`).
    pub deductible_vat_minor: i64,
    /// Sales-book KVO from `.atcp`.
    pub sales_kvo: String,
    /// Optional purchase-book deduction KVO from `.atcp` (populated when `has_deduction_right`).
    pub purchase_kvo: Option<String>,
    /// Emitted canonical ledger deltas.
    pub deltas: Vec<DeltaOut>,
}

/// Evaluates Art. 161 / 174.2 tax agent duties from a prefetched JCS snapshot.
pub fn evaluate_tax_agent(batch_jcs: &str) -> Result<TaxAgentOutcome, PackErr> {
    let root_val = parse_json(batch_jcs)?;
    let root = as_obj(&root_val, "root")?;

    let operation_kind = req_str(root, "operation_kind")?.to_string();
    let taxpayer_regime = req_str(root, "taxpayer_regime")?.to_string();
    let date_basis = req_str(root, "date_basis")?.to_string();
    let tax_point_date = req_str(root, "tax_point_date")?.to_string();
    let gross_minor = req_minor_str(root, "gross_minor")?;
    let rate_num = req_i64(root, "calc_rate_num")?;
    let rate_den = req_i64(root, "calc_rate_den")?;
    let rm = parse_rounding_mode(req_str(root, "rounding_mode")?)?;
    let has_deduction_right = req_bool(root, "has_deduction_right")?;
    let sales_kvo = req_str(root, "sales_kvo")?.to_string();
    let purchase_kvo_opt = opt_str(root, "purchase_kvo")?.map(str::to_string);
    let coa = req_obj(root, "coa_profile")?;
    let acc_agent_clearing = req_str(coa, "vat_tax_agent_clearing")?.to_string();
    let acc_agent_payable = req_str(coa, "vat_tax_agent_payable")?.to_string();

    if gross_minor <= 0 || rate_num < 0 || rate_den <= 0 {
        return Err(PackErr::invalid("invalid tax agent base or rational rate"));
    }
    if tax_point_date.len() != 10 {
        return Err(PackErr::invalid("tax_point_date must be YYYY-MM-DD"));
    }

    match operation_kind.as_str() {
        "STATE_RENT_OR_FOREIGN" => {
            if date_basis != "payment" {
                return Err(PackErr::invalid(
                    "STATE_RENT_OR_FOREIGN requires date_basis = 'payment'",
                ));
            }
        }
        "SCRAP_HIDES_PAPER_COPPER_P8" => {
            if date_basis != "advance" && date_basis != "shipment" {
                return Err(PackErr::invalid(
                    "SCRAP_HIDES_PAPER_COPPER_P8 requires date_basis in ('advance', 'shipment')",
                ));
            }
        }
        other => {
            return Err(PackErr::invalid(alloc::format!(
                "unknown tax agent operation_kind `{other}`"
            )));
        }
    }

    let prod = i128::from(gross_minor)
        .checked_mul(i128::from(rate_num))
        .ok_or_else(|| PackErr::invalid("tax agent product overflow"))?;
    let vat_minor = checked_gl_i64(
        div_rounded_i128(prod, i128::from(rate_den), rm)?,
        "agent_vat",
    )?;
    let base_net_minor = gross_minor
        .checked_sub(vat_minor)
        .ok_or_else(|| PackErr::invalid("tax agent net base underflow"))?;

    let entry_kind = if operation_kind == "STATE_RENT_OR_FOREIGN" {
        "TAX_WITHHELD"
    } else {
        "TAX_REVERSE_CHARGE"
    };

    let mut out_meta = BTreeMap::new();
    out_meta.insert(
        "operation_kind".to_string(),
        JVal::Str(operation_kind.clone()),
    );
    out_meta.insert(
        "taxpayer_regime".to_string(),
        JVal::Str(taxpayer_regime.clone()),
    );
    out_meta.insert("date_basis".to_string(), JVal::Str(date_basis.clone()));
    out_meta.insert(
        "tax_point_date".to_string(),
        JVal::Str(tax_point_date.clone()),
    );
    out_meta.insert("kvo_code".to_string(), JVal::Str(sales_kvo.clone()));
    out_meta.insert(
        "debit_account".to_string(),
        JVal::Str(acc_agent_clearing.clone()),
    );
    out_meta.insert(
        "credit_account".to_string(),
        JVal::Str(acc_agent_payable.clone()),
    );
    out_meta.insert(
        "has_deduction_right".to_string(),
        JVal::Bool(has_deduction_right),
    );

    let mut deltas = vec![DeltaOut {
        entry_kind: entry_kind.to_string(),
        sign: 1,
        base_minor: base_net_minor,
        tax_minor: vat_minor,
        gl_account_code: Some(acc_agent_payable.clone()),
        tags: vec![("RU:VAT:S2:L060:TAX".to_string(), 1)],
        metadata_json: to_jcs_string(&JVal::Object(out_meta)),
    }];

    let (deductible_vat_minor, purchase_kvo) = if has_deduction_right {
        let pkvo = purchase_kvo_opt.ok_or_else(|| {
            PackErr::invalid("purchase_kvo is required when has_deduction_right is true")
        })?;
        let mut ded_meta = BTreeMap::new();
        ded_meta.insert(
            "operation_kind".to_string(),
            JVal::Str(operation_kind.clone()),
        );
        ded_meta.insert(
            "taxpayer_regime".to_string(),
            JVal::Str(taxpayer_regime.clone()),
        );
        ded_meta.insert("date_basis".to_string(), JVal::Str(date_basis.clone()));
        ded_meta.insert(
            "tax_point_date".to_string(),
            JVal::Str(tax_point_date.clone()),
        );
        ded_meta.insert("kvo_code".to_string(), JVal::Str(pkvo.clone()));
        ded_meta.insert("debit_account".to_string(), JVal::Str(acc_agent_payable));
        ded_meta.insert("credit_account".to_string(), JVal::Str(acc_agent_clearing));
        deltas.push(DeltaOut {
            entry_kind: "TAX_INPUT".to_string(),
            sign: 1,
            base_minor: gross_minor,
            tax_minor: vat_minor,
            gl_account_code: Some(req_str(coa, "vat_payable")?.to_string()),
            tags: vec![("RU:VAT:S3:L180:TAX".to_string(), 1)],
            metadata_json: to_jcs_string(&JVal::Object(ded_meta)),
        });
        (vat_minor, Some(pkvo))
    } else {
        (0, None)
    };

    Ok(TaxAgentOutcome {
        operation_kind,
        taxpayer_regime,
        date_basis,
        tax_point_date,
        vat_minor,
        deductible_vat_minor,
        sales_kvo,
        purchase_kvo,
        deltas,
    })
}

/// Runs `RU_VAT_TAX_AGENT_161` returning canonical [`DeltaOut`] entries.
pub fn run_procedure(batch_jcs: &str) -> Result<Vec<DeltaOut>, PackErr> {
    Ok(evaluate_tax_agent(batch_jcs)?.deltas)
}
