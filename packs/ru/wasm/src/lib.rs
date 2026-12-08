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
/// Strict zero-float JSON parser and RFC 8785 JCS serializer.
pub mod json;
/// Municipal tourist tax and corporate property tax verification engines.
pub mod local_taxes {
    /// Four-state `TerritoryCoverageState` tourist tax and 425-FZ corporate property verifier.
    pub mod tourist_and_property;
}
/// Checked integer arithmetic, explicit rounding modes, and Hamilton allocation.
pub mod math;
/// Corporate profit tax (`25%` / IT `5%`), PBU 18/02 No. 121n, and Appendix 5 branch allocator.
pub mod osno;
/// Patent tax system (`PSN 6%`) and asymmetric `USN + PSN` cross-limit engine.
pub mod psn {
    /// Day-prorated patent calculation and `20M -> 15M -> 10M` cross-limit evaluator.
    pub mod patent_and_cross_limit;
}
mod usn;
/// Pure RU VAT period procedures.
pub mod vat;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::json::{JVal, parse_json};
use crate::math::PackErr;

/// Execute one country procedure against a host-prefetched snapshot (native or WIT).
pub fn dispatch_procedure(code: &str, snapshot: &str) -> Result<Vec<vat::DeltaOut>, PackErr> {
    match code {
        "RU_USN_THRESHOLD_EVAL"
        | "RU_USN_TAX_AND_IP_CALC"
        | "RU_USN_KUDIR_LATTICE"
        | "ru.kudir.evaluate_lattice" => usn::run(code, snapshot),
        "RU_OSNO_PROFIT_25"
        | "RU_OSNO_PBU18_121N"
        | "ru.cit.pbu18_balance_method"
        | "RU_OSNO_BRANCH_APP5" => osno::run(code, snapshot),
        "RU_AUSN_MONTHLY" => ausn::monthly_settlement::run_ausn_monthly(snapshot),
        "RU_PSN_CROSS_LIMIT" => psn::patent_and_cross_limit::run_psn_cross_limit(snapshot),
        "RU_TOURIST_TAX" => local_taxes::tourist_and_property::run_tourist_tax(snapshot),
        "RU_CORP_PROPERTY_VERIFY" => {
            local_taxes::tourist_and_property::run_corp_property_verify(snapshot)
        }
        _ => vat::dispatch_procedure(code, snapshot),
    }
}

/// Pure return compilation shared between compact and streaming exports.
pub fn compile_return_xml(
    form_code: &str,
    format_version: &str,
    period: &str,
    boxes: &[(String, i64)],
    rows_count: usize,
) -> Vec<u8> {
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><VatReturn form=\"{}\" version=\"{}\" period=\"{}\" rows=\"{}\">",
        escape_xml(form_code),
        escape_xml(format_version),
        escape_xml(period),
        rows_count
    );
    for (tag, minor) in boxes {
        out.push_str(&format!(
            "<Box code=\"{}\" minor=\"{}\"/>",
            escape_xml(tag),
            minor
        ));
    }
    out.push_str("</VatReturn>");
    out.into_bytes()
}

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

#[cfg(target_arch = "wasm32")]
#[expect(
    unsafe_code,
    reason = "wit-bindgen generates canonical WASI 0.2 ABI export shims"
)]
mod wit_export {
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::cell::Cell;

    wit_bindgen::generate!({
        path: "../../../contracts/wit/aifina-tax.wit",
        world: "country-tax-pack",
    });

    use exports::aifina::tax::streaming::{Guest as StreamingGuest, GuestStreamCompiler};

    struct RuVatPack;

    struct RuStreamCompiler {
        form_code: String,
        format_version: String,
        period: String,
        boxes: Vec<(String, i64)>,
        row_count: Cell<usize>,
    }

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
            let rows_count = match crate::json::parse_json(&batch_snapshot_jcs).map_err(map_err)? {
                crate::json::JVal::Array(arr) => arr.len(),
                crate::json::JVal::Object(map) => map
                    .get("input")
                    .and_then(|v| match v {
                        crate::json::JVal::Object(inner) => inner.get("rows"),
                        _ => None,
                    })
                    .and_then(|v| match v {
                        crate::json::JVal::Array(arr) => Some(arr.len()),
                        _ => None,
                    })
                    .unwrap_or(0),
                _ => 0,
            };
            let pairs: Vec<(String, i64)> = boxes
                .iter()
                .map(|b| (b.tag_code.clone(), b.total_minor))
                .collect();
            let payload_bytes =
                crate::compile_return_xml(&form_code, &format_version, &period, &pairs, rows_count);
            Ok(ReturnOutput {
                form_code,
                format_version,
                encoding: "UTF-8".into(),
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
            _header_jcs: String,
            boxes: Vec<TagAggregate>,
        ) -> Self {
            Self {
                form_code,
                format_version,
                period,
                boxes: boxes
                    .into_iter()
                    .map(|b| (b.tag_code, b.total_minor))
                    .collect(),
                row_count: Cell::new(0),
            }
        }

        fn push_chunk(
            &self,
            _section_code: String,
            chunk_jcs: String,
        ) -> Result<Vec<u8>, PackError> {
            let count = crate::parse_chunk_rows(&chunk_jcs).map_err(map_err)?;
            let next = self
                .row_count
                .get()
                .checked_add(count)
                .ok_or_else(|| map_err(crate::math::PackErr::invalid("row count overflow")))?;
            self.row_count.set(next);
            Ok(Vec::new())
        }

        fn finish(&self) -> Result<Vec<u8>, PackError> {
            Ok(crate::compile_return_xml(
                &self.form_code,
                &self.format_version,
                &self.period,
                &self.boxes,
                self.row_count.get(),
            ))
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
