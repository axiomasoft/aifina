//! Pure KKT FFD 1.2 receipt and UPD reconciler (tags 1199 / 1200, 0 hardcoded codes).

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{
    JVal, as_obj, jcs_obj, parse_json, req_arr, req_i64, req_minor_str, req_obj, req_str,
};
use crate::math::PackErr;
use crate::vat::DeltaOut;

/// Result of reconciling a KKT FFD 1.2 fiscal receipt against B2C summary or B2B UPD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalReconcileOutcome {
    /// Mode (`B2C_SUMMARY` or `B2B_CONSOLIDATED_UPD`).
    pub mode: String,
    /// Resolved KVO code from `.atcp`.
    pub kvo_code: String,
    /// Resolved VAT rate code from catalog mapping of tag 1199.
    pub vat_rate_code: String,
    /// Whether `vat_invoice_id` may be NULL (`true` for B2C summary).
    pub allow_null_invoice: bool,
    /// Accepted VAT total in minor units.
    pub accepted_vat_minor: i64,
    /// Signed difference `vat_receipt_minor - vat_upd_minor` (`0` for B2C summary).
    pub rounding_delta_minor: i64,
    /// Emitted canonical ledger deltas.
    pub deltas: Vec<DeltaOut>,
}

/// Evaluates `RU_VAT_FISCAL_RECONCILE` from a prefetched JCS snapshot.
pub fn evaluate_fiscal_reconcile(batch_jcs: &str) -> Result<FiscalReconcileOutcome, PackErr> {
    let root_val = parse_json(batch_jcs)?;
    let root = as_obj(&root_val, "root")?;

    let mode = req_str(root, "mode")?.to_string();
    let kvo_code = req_str(root, "kvo_code")?.to_string();
    let tag_1199 = req_i64(root, "tag_1199_code")?;
    let catalog = req_arr(root, "kkt_1199_catalog")?;
    let vat_rate_code = lookup_tag_1199(catalog, tag_1199)?;
    let coa = req_obj(root, "coa_profile")?;
    let acc_pay = req_str(coa, "vat_payable")?.to_string();

    let js = |s: &str| JVal::Str(s.to_string());
    match mode.as_str() {
        "B2C_SUMMARY" => {
            let gross_minor = req_minor_str(root, "gross_minor")?;
            let tag_1200_vat = req_minor_str(root, "tag_1200_vat_minor")?;
            if gross_minor < 0 || tag_1200_vat < 0 || tag_1200_vat > gross_minor {
                return Err(PackErr::invalid("invalid B2C tag 1200 VAT or gross amount"));
            }
            let metadata_json = jcs_obj(&[
                ("mode", js(&mode)),
                ("kvo_code", js(&kvo_code)),
                ("tag_1199_code", JVal::Int(tag_1199)),
                ("vat_rate_code", js(&vat_rate_code)),
                ("allow_null_invoice", JVal::Bool(true)),
                ("tag_1200_vat_minor", JVal::Str(tag_1200_vat.to_string())),
            ]);
            let deltas = vec![DeltaOut {
                entry_kind: "TAX_OUTPUT".to_string(),
                sign: 1,
                base_minor: gross_minor - tag_1200_vat,
                tax_minor: tag_1200_vat,
                gl_account_code: Some(acc_pay),
                tags: vec![("RU:VAT:S9:B2C:TAX".to_string(), 1)],
                metadata_json,
            }];
            Ok(FiscalReconcileOutcome {
                mode,
                kvo_code,
                vat_rate_code,
                allow_null_invoice: true,
                accepted_vat_minor: tag_1200_vat,
                rounding_delta_minor: 0,
                deltas,
            })
        }
        "B2B_CONSOLIDATED_UPD" => {
            let line_count = req_i64(root, "line_count")?;
            let vat_receipt = req_minor_str(root, "vat_receipt_minor")?;
            let vat_upd = req_minor_str(root, "vat_upd_minor")?;
            let gross_upd = req_minor_str(root, "gross_upd_minor")?;
            if line_count <= 0 || vat_receipt < 0 || vat_upd < 0 || gross_upd < vat_upd {
                return Err(PackErr::invalid("invalid B2B UPD reconciliation inputs"));
            }
            let delta = vat_receipt
                .checked_sub(vat_upd)
                .ok_or_else(|| PackErr::invalid("delta overflow"))?;
            if delta.abs() > line_count {
                return Err(PackErr::new(
                    "aifina.tax.kkt_rounding_tolerance_exceeded",
                    format!(
                        "|vat_receipt - vat_upd| = {} exceeds line_count tolerance {}",
                        delta.abs(),
                        line_count
                    ),
                    "Issue a KKT correction receipt or reconcile per-line VAT totals",
                ));
            }
            let metadata_json = jcs_obj(&[
                ("mode", js(&mode)),
                ("kvo_code", js(&kvo_code)),
                ("tag_1199_code", JVal::Int(tag_1199)),
                ("vat_rate_code", js(&vat_rate_code)),
                ("line_count", JVal::Int(line_count)),
                ("rounding_delta_minor", JVal::Str(delta.to_string())),
                ("needs_correction_receipt", JVal::Bool(false)),
            ]);
            let deltas = vec![DeltaOut {
                entry_kind: "TAX_OUTPUT".to_string(),
                sign: 1,
                base_minor: gross_upd - vat_upd,
                tax_minor: vat_upd,
                gl_account_code: Some(acc_pay),
                tags: vec![("RU:VAT:S9:B2B:TAX".to_string(), 1)],
                metadata_json,
            }];
            Ok(FiscalReconcileOutcome {
                mode,
                kvo_code,
                vat_rate_code,
                allow_null_invoice: false,
                accepted_vat_minor: vat_upd,
                rounding_delta_minor: delta,
                deltas,
            })
        }
        other => Err(PackErr::invalid(format!(
            "unknown fiscal reconciliation mode `{other}`"
        ))),
    }
}

fn lookup_tag_1199(catalog: &[JVal], code: i64) -> Result<String, PackErr> {
    for entry in catalog {
        let obj = as_obj(entry, "kkt_1199_catalog[]")?;
        if req_i64(obj, "code")? == code {
            return Ok(req_str(obj, "vat_rate_code")?.to_string());
        }
    }
    Err(PackErr::new(
        "aifina.tax.unknown_kkt_tag_1199",
        format!("KKT tag 1199 code `{code}` not found in signed catalog"),
        "Refresh signed packs/ru/atcp/catalogs/vat_kvo_and_kkt1199.json",
    ))
}

/// Runs `RU_VAT_FISCAL_RECONCILE` returning canonical [`DeltaOut`] entries.
pub fn run_procedure(batch_jcs: &str) -> Result<Vec<DeltaOut>, PackErr> {
    Ok(evaluate_fiscal_reconcile(batch_jcs)?.deltas)
}
