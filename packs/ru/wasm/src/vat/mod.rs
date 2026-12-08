//! Pure RU VAT deterministic period procedures (zero I/O, zero floats, zero tax literals).

#![forbid(unsafe_code)]

/// KKT FFD 1.2 receipt and UPD reconciler.
pub mod fiscal_reconciler;
/// Art. 170 p. 4 / 4.1 5% separate VAT proportion engine.
pub mod separate_5pct_ppm;
/// Snapshot types and parser for Art. 170 separate VAT.
pub mod separate_5pct_types;
/// Art. 161 / 174.2 tax agent VAT engine.
pub mod tax_agent_161;
/// 2025 <-> 2026 VAT rate transition scenarios (FNS letters SD-4-3/11802@ & SD-4-3/20667@).
pub mod transition_2025_2026;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::math::PackErr;

/// Pure delta record mapped 1:1 to WIT `aifina:tax/types.ledger-delta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeltaOut {
    /// Entry classification (`TAX_OUTPUT`, `TAX_INPUT`, `TAX_ADVANCE`, `TAX_WITHHELD`, `TAX_REVERSE_CHARGE`, `cost_adjustment`).
    pub entry_kind: String,
    /// Signed direction (`+1` or `-1`).
    pub sign: i8,
    /// Tax base in minor units.
    pub base_minor: i64,
    /// Tax amount in minor units.
    pub tax_minor: i64,
    /// Resolved GL account code from signed `coa_profile`.
    pub gl_account_code: Option<String>,
    /// Filing box tags `(tag_code, tag_sign)`.
    pub tags: Vec<(String, i8)>,
    /// Canonical RFC 8785 JCS metadata payload.
    pub metadata_json: String,
}

/// Dispatches a pure batch-prefetch procedure call by code.
pub fn dispatch_procedure(
    procedure_code: &str,
    batch_snapshot_jcs: &str,
) -> Result<Vec<DeltaOut>, PackErr> {
    match procedure_code {
        "ru.vat.art170_5pct" | "RU_VAT_SEPARATE_5PCT" => {
            separate_5pct_ppm::run_procedure(batch_snapshot_jcs)
        }
        "RU_VAT_TRANSITION" | "ru.vat.transition_2025_2026" => {
            transition_2025_2026::run_procedure(batch_snapshot_jcs)
        }
        "RU_VAT_TAX_AGENT_161" | "ru.vat.tax_agent_161" => {
            tax_agent_161::run_procedure(batch_snapshot_jcs)
        }
        "RU_VAT_FISCAL_RECONCILE" | "ru.vat.fiscal_reconcile" => {
            fiscal_reconciler::run_procedure(batch_snapshot_jcs)
        }
        _ => Err(PackErr::new(
            "aifina.tax.unknown_procedure",
            format!("unknown RU VAT procedure `{procedure_code}`"),
            "Use one of ru.vat.art170_5pct, RU_VAT_TRANSITION, RU_VAT_TAX_AGENT_161, RU_VAT_FISCAL_RECONCILE",
        )),
    }
}
