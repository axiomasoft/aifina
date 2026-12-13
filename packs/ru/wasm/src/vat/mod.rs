//! Pure RU VAT deterministic period procedures (zero I/O, zero floats, zero tax literals).

#![forbid(unsafe_code)]

/// Pure operational book projection planners for advance receipt and clearing.
pub mod advance_book_planner;
/// Pure advance clearing validator and FIFO allocation planner.
pub mod advance_clearing;
/// Pure advance rebooking validator and replacement purchase-book planner.
pub mod advance_rebooking;
/// Pure advance reclassification / storno validator and sales-book planner.
pub mod advance_reclassification;
/// Pure advance unallocation / reversal sheet routing and balance restoration validator.
pub mod advance_unallocation;
/// Pure Advance VAT 76 coordinator and PP No. 26 line `5b` / col `11a` / col `7a` builders.
pub mod advance_vat_76_coordinator;
/// Pure VAT codec, invariant validation, and rate-code derivation.
pub mod codec;
mod export_penalty;
/// KKT FFD 1.2 receipt and UPD reconciler.
pub mod fiscal_reconciler;
/// Pure rounded-zero advance capture validator and net/VAT/gross calculator.
pub mod rounded_advance;
/// Art. 170 p. 4 / 4.1 5% separate VAT proportion engine.
pub mod separate_5pct_ppm;
/// Snapshot types and parser for Art. 170 separate VAT.
pub mod separate_5pct_types;
/// Pure Stage 6V Art. 170 outcome validation and item-split grouping planner.
pub mod stage_6v_bridge;
/// Art. 161 / 174.2 tax agent VAT engine.
pub mod tax_agent_161;
/// 2025 <-> 2026 VAT rate transition scenarios (FNS letters SD-4-3/11802@ & SD-4-3/20667@).
pub mod transition_2025_2026;
/// Pure Books 1137 / PP No. 26 rules: 4-date cutoff, 3-year deduction cap, Section 3 rounding.
pub mod vat_books_1137_service;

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
        "ru.vat.export_penalty" => export_penalty::run(batch_snapshot_jcs),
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
        "ru.vat.knd1151001_rollup" | "RU_VAT_KND1151001_ROLLUP" => {
            run_knd1151001_rollup(batch_snapshot_jcs)
        }
        _ => Err(PackErr::new(
            "aifina.tax.unknown_procedure",
            format!("unknown RU VAT procedure `{procedure_code}`"),
            "Use one of ru.vat.art170_5pct, ru.vat.knd1151001_rollup, RU_VAT_TRANSITION, RU_VAT_TAX_AGENT_161, RU_VAT_FISCAL_RECONCILE",
        )),
    }
}

/// Validates a host-prefetched `filing_batch::Batch` JCS snapshot for `KND1151001` return compilation.
///
/// All committed VAT event legs are already aggregated in `boxes`/`cells` by the universal tax engine;
/// returning zero additional deltas avoids duplicating ledger rows while enforcing strict JCS shape.
fn run_knd1151001_rollup(batch_snapshot_jcs: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let val = crate::json::parse_json(batch_snapshot_jcs)?;
    let root = crate::json::as_obj(&val, "filing_batch")?;
    let _ = crate::json::req_arr(root, "rows")?;
    let _ = crate::json::req_obj(root, "boxes")?;
    let _ = crate::json::req_obj(root, "cells")?;
    let _ = crate::json::req_arr(root, "history")?;
    Ok(Vec::new())
}
