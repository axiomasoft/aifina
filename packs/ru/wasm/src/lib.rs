//! Deterministic WASI 0.2 country tax pack (`aifina:tax@1.0.0`, `world country-tax-pack`).
//!
//! Pure integer compute: zero `f32`/`f64`, zero I/O, zero N+1 host callbacks.

#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;
#[cfg(target_arch = "wasm32")]
extern crate rlibc;

#[cfg(target_arch = "wasm32")]
#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

/// Automated simplified tax regime (`AUSN 8%/20%`, protocol `1.3.3`).
pub mod ausn {
    /// Monthly AUSN settlement, bank markup validation, and SFR `69.11` accrual.
    pub mod monthly_settlement;
}
/// Pure RU banking, acquiring, 58n, and treasury validators.
pub mod bank;
pub mod bfo_fsbu4;
/// Pure RU catering VAT exemption eligibility evaluator.
pub mod catering;
/// Statutory declaration compilers for compact and streaming filings.
pub mod declarations;
/// Pure RU EAEU compliance policy and FTS StatForm XML compiler.
pub mod eaeu;
/// Pure RU EDO formal XML emitters (UPD 5.03, UKD 5.02, US, ON_DOCNPNO, ON_AKTSVEROTP).
pub mod edo;
pub use aifina_pack_common_wasm::{json, math};
pub use declarations::compile_return_xml;
/// Municipal tourist tax and corporate property tax verification engines.
pub mod local_taxes {
    /// Four-state `TerritoryCoverageState` tourist tax and 425-FZ corporate property verifier.
    pub mod tourist_and_property;
}
/// `aifina:localization@2.0.0` `evaluate-batch` contract and dispatcher.
pub mod localization;
/// Corporate profit tax (`25%` / IT `5%`), PBU 18/02 No. 121n, and Appendix 5 branch allocator.
pub mod osno;
mod payroll;
/// Patent tax system (`PSN 6%`) and asymmetric `USN + PSN` cross-limit engine.
pub mod psn {
    /// Day-prorated patent calculation and `20M -> 15M -> 10M` cross-limit evaluator.
    pub mod patent_and_cross_limit;
    /// PSN patent registry evaluation summary & cross-limit validator.
    pub mod psn_and_local_coordinator;
}
pub mod rnpt_tax_router;
/// Pure RU marketplace seller tax procedure (`ru.marketplace.seller_tax`).
pub mod seller_tax;
/// Pure RU simplified tax system (`USN`) procedures and planners.
pub mod usn;
/// Pure RU VAT period procedures.
pub mod vat;

use alloc::string::String;
use alloc::vec::Vec;

use crate::json::{JVal, parse_json};
use crate::math::PackErr;

/// Execute one country procedure against a host-prefetched snapshot (native or WIT).
pub fn dispatch_procedure(code: &str, snapshot: &str) -> Result<Vec<vat::DeltaOut>, PackErr> {
    match code {
        "ru.traceability.route" => rnpt_tax_router::run(snapshot),
        "ru.marketplace.seller_tax" => seller_tax::run(snapshot),
        "RU_USN_THRESHOLD_EVAL"
        | "RU_USN_TAX_AND_IP_CALC"
        | "RU_USN_KUDIR_LATTICE"
        | "ru.kudir.evaluate_lattice" => usn::run(code, snapshot),
        "RU_OSNO_PROFIT_25"
        | "RU_OSNO_PBU18_121N"
        | "ru.cit.pbu18_balance_method"
        | "RU_OSNO_BRANCH_APP5" => osno::run(code, snapshot),
        "RU_PAYROLL_CASH_WITHHOLDING" => payroll::cash_withholding::run(snapshot),
        "RU_PAYROLL_MONTHLY_CONTRIBUTIONS" => payroll::monthly_contributions::run(snapshot),
        "RU_PAYROLL_GARNISHMENT" => payroll::garnishment::run(snapshot),
        "RU_PAYROLL_KS_EVAL" => payroll::ks_evaluator::run(snapshot),
        "RU_AUSN_MONTHLY" => ausn::monthly_settlement::run_ausn_monthly(snapshot),
        "RU_PSN_CROSS_LIMIT" => psn::patent_and_cross_limit::run_psn_cross_limit(snapshot),
        "RU_TOURIST_TAX" => local_taxes::tourist_and_property::run_tourist_tax(snapshot),
        "RU_CORP_PROPERTY_VERIFY" => {
            local_taxes::tourist_and_property::run_corp_property_verify(snapshot)
        }
        "ru.localization.evaluate_batch" => {
            localization::dispatch_evaluate_batch_envelope(snapshot)
        }
        _ => vat::dispatch_procedure(code, snapshot),
    }
}

mod localization_batch;
pub use localization_batch::{
    LocalizationBatchRequest, LocalizationBatchResponse, LocalizationEvalItem,
    evaluate_localization_batch, hex_encode,
};

fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Validates and counts rows in a streaming JCS chunk (`<= 2000` items).
pub fn parse_chunk_rows(chunk_jcs: &str) -> Result<usize, PackErr> {
    let val = parse_json(chunk_jcs)?;
    let JVal::Array(rows) = val else {
        return Err(PackErr::invalid("chunk must be a JCS array"));
    };
    if rows.len() > 2_000 {
        return Err(PackErr::invalid("chunk exceeds 2000-row streaming bound"));
    }
    Ok(rows.len())
}

#[cfg(all(target_arch = "wasm32", not(feature = "localization-v2")))]
#[expect(
    unsafe_code,
    reason = "wit-bindgen generates canonical WASI 0.2 ABI export shims"
)]
mod wit_export {
    use crate::{declarations::ReturnCompiler, math::PackErr};
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::cell::RefCell;

    wit_bindgen::generate!({
        path: "../../../contracts/wit/aifina-tax.wit",
        world: "country-tax-pack",
    });

    use exports::aifina::tax::streaming::{Guest as StreamingGuest, GuestStreamCompiler};

    struct RuVatPack;

    struct RuStreamCompiler(RefCell<Result<Option<ReturnCompiler>, PackErr>>);
    fn map_err(err: crate::math::PackErr) -> PackError {
        PackError {
            code: err.code,
            detail: err.detail,
            hint: err.hint,
        }
    }

    impl Guest for RuVatPack {
        fn run_period_procedure(
            procedure_code: String,
            batch_snapshot_jcs: String,
        ) -> Result<Vec<LedgerDelta>, PackError> {
            let deltas =
                crate::dispatch_procedure(&procedure_code, &batch_snapshot_jcs).map_err(map_err)?;
            Ok(deltas
                .into_iter()
                .map(|d| LedgerDelta {
                    entry_kind: d.entry_kind,
                    sign: d.sign,
                    base_minor: d.base_minor,
                    tax_minor: d.tax_minor,
                    gl_account_code: d.gl_account_code,
                    tags: d.tags,
                    metadata_json: d.metadata_json,
                })
                .collect())
        }

        fn compile_return(
            form_code: String,
            format_version: String,
            period: String,
            boxes: Vec<TagAggregate>,
            batch_snapshot_jcs: String,
        ) -> Result<ReturnOutput, PackError> {
            let pairs: Vec<(String, i64)> = boxes
                .iter()
                .map(|b| (b.tag_code.clone(), b.total_minor))
                .collect();
            let (payload_bytes, encoding) = crate::declarations::compact(
                &form_code,
                &format_version,
                &period,
                &pairs,
                &batch_snapshot_jcs,
            )
            .map_err(map_err)?;
            Ok(ReturnOutput {
                form_code,
                format_version,
                encoding: encoding.into(),
                payload_bytes,
                boxes,
            })
        }
    }

    impl StreamingGuest for RuVatPack {
        type StreamCompiler = RuStreamCompiler;
    }

    impl GuestStreamCompiler for RuStreamCompiler {
        fn new(
            form_code: String,
            format_version: String,
            period: String,
            header_jcs: String,
            boxes: Vec<TagAggregate>,
        ) -> Self {
            let pairs = boxes
                .into_iter()
                .map(|b| (b.tag_code, b.total_minor))
                .collect::<Vec<_>>();
            Self(RefCell::new(
                ReturnCompiler::new(&form_code, &format_version, &period, &pairs, &header_jcs)
                    .map(Some),
            ))
        }

        fn push_chunk(
            &self,
            section_code: String,
            chunk_jcs: String,
        ) -> Result<Vec<u8>, PackError> {
            self.0
                .borrow_mut()
                .as_mut()
                .map_err(|e| map_err(e.clone()))?
                .as_mut()
                .ok_or_else(|| map_err(PackErr::invalid("stream already finished")))?
                .push_chunk(&section_code, &chunk_jcs)
                .map_err(map_err)
        }

        fn finish(&self) -> Result<Vec<u8>, PackError> {
            self.0
                .borrow_mut()
                .as_mut()
                .map_err(|e| map_err(e.clone()))?
                .take()
                .ok_or_else(|| map_err(PackErr::invalid("stream already finished")))?
                .finish()
                .map_err(map_err)
        }
    }

    export!(RuVatPack);

    fn alloc_aligned<T>(new_len: usize) -> *mut u8 {
        let count = new_len.div_ceil(core::mem::size_of::<T>());
        let mut v = Vec::<T>::with_capacity(count);
        let ptr = v.as_mut_ptr().cast::<u8>();
        core::mem::forget(v);
        ptr
    }

    #[unsafe(export_name = "cabi_realloc")]
    extern "C" fn cabi_realloc(
        _old_ptr: *mut u8,
        old_len: usize,
        align: usize,
        new_len: usize,
    ) -> *mut u8 {
        if old_len != 0 {
            core::arch::wasm32::unreachable();
        }
        if new_len == 0 {
            return core::ptr::without_provenance_mut(align);
        }
        match align {
            1 => alloc_aligned::<u8>(new_len),
            2 => alloc_aligned::<u16>(new_len),
            4 => alloc_aligned::<u32>(new_len),
            8 => alloc_aligned::<u64>(new_len),
            16 => alloc_aligned::<u128>(new_len),
            _ => core::arch::wasm32::unreachable(),
        }
    }
}

#[cfg(all(target_arch = "wasm32", feature = "localization-v2"))]
#[expect(
    unsafe_code,
    reason = "wit-bindgen generates canonical WASI 0.2 ABI export shims"
)]
mod wit_localization_export {
    use alloc::vec::Vec;

    wit_bindgen::generate!({
        path: "../../../contracts/wit/aifina-localization-2.0.wit",
        world: "localization-pack",
    });

    struct RuLocalizationPack;

    impl Guest for RuLocalizationPack {
        fn evaluate_batch(request: BatchEvalRequest) -> Result<BatchEvalResponse, EvalError> {
            use aifina::localization::types as wit_types;
            let req = crate::localization::BatchEvalRequest {
                operation_code: request.operation_code,
                effective_date: request.effective_date,
                policy_snapshot_json: request.policy_snapshot_json,
                batch_facts_jcs: request.batch_facts_jcs,
            };
            let resp = crate::localization::evaluate_batch(&req).map_err(|e| EvalError {
                code: e.code,
                detail: e.detail,
                hint: e.hint,
            })?;
            Ok(BatchEvalResponse {
                pack_version: resp.pack_version,
                items: resp
                    .items
                    .into_iter()
                    .map(|it| wit_types::EvalOutputItem {
                        item_key: it.item_key,
                        result_jcs: it.result_jcs,
                        rule_trace_sha256: it.rule_trace_sha256,
                    })
                    .collect(),
                summary_jcs: resp.summary_jcs,
            })
        }
    }

    export!(RuLocalizationPack);

    fn alloc_aligned<T>(new_len: usize) -> *mut u8 {
        let count = new_len.div_ceil(core::mem::size_of::<T>());
        let mut v = Vec::<T>::with_capacity(count);
        let ptr = v.as_mut_ptr().cast::<u8>();
        core::mem::forget(v);
        ptr
    }

    #[unsafe(export_name = "cabi_realloc")]
    extern "C" fn cabi_realloc(
        _old_ptr: *mut u8,
        old_len: usize,
        align: usize,
        new_len: usize,
    ) -> *mut u8 {
        if old_len != 0 {
            core::arch::wasm32::unreachable();
        }
        if new_len == 0 {
            return core::ptr::without_provenance_mut(align);
        }
        match align {
            1 => alloc_aligned::<u8>(new_len),
            2 => alloc_aligned::<u16>(new_len),
            4 => alloc_aligned::<u32>(new_len),
            8 => alloc_aligned::<u64>(new_len),
            16 => alloc_aligned::<u128>(new_len),
            _ => core::arch::wasm32::unreachable(),
        }
    }
}
