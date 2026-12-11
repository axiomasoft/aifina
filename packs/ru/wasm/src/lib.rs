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

/// Canonical `aifina:localization@2.0.0` batch evaluation request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizationBatchRequest {
    /// Stable operation or rule-set code inside the RU localization pack.
    pub operation_code: String,
    /// Effective business date (`YYYY-MM-DD`).
    pub effective_date: String,
    /// Canonical RFC 8785 JCS policy snapshot loaded from `.atcp/2.0`.
    pub policy_snapshot_json: String,
    /// Canonical RFC 8785 JCS batch of domain facts prefetched by the host.
    pub batch_facts_jcs: String,
}

/// Deterministic output record produced for `aifina:localization@2.0.0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizationEvalItem {
    /// Logical item or rule identifier.
    pub item_key: String,
    /// Canonical RFC 8785 JCS result payload.
    pub result_jcs: String,
    /// Deterministic rule trace digest hex.
    pub rule_trace_sha256: String,
}

/// Aggregated `aifina:localization@2.0.0` batch evaluation response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizationBatchResponse {
    /// Pack digest/version stamp.
    pub pack_version: String,
    /// Ordered deterministic evaluation outputs.
    pub items: Vec<LocalizationEvalItem>,
    /// Canonical RFC 8785 JCS summary envelope.
    pub summary_jcs: String,
}

/// Encode bytes as lowercase hex without extra dependencies.
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Deterministic `aifina:localization@2.0.0` batch evaluation dispatcher for RU XML & validators.
pub fn evaluate_localization_batch(
    req: &LocalizationBatchRequest,
) -> Result<LocalizationBatchResponse, PackErr> {
    let val = parse_json(&req.batch_facts_jcs)?;
    let obj = crate::json::as_obj(&val, "batch_facts_jcs")?;
    let (item_key, result_jcs) = match req.operation_code.as_str() {
        "ru.edo.universal_message.encode" => {
            let code = edo::universal_messages_us::UniversalMessageCode::from_wire(
                crate::json::req_str(obj, "code")?,
            )?;
            let reason =
                crate::json::opt_str(obj, "reasonText")?.map(alloc::string::ToString::to_string);
            let bytes = edo::universal_messages_us::UniversalMessage {
                code,
                reason_text: reason,
            }
            .encode_cp1251()?;
            (
                code.as_wire().into(),
                crate::json::jcs_obj(&[("xmlCp1251Hex", JVal::Str(hex_encode(&bytes)))]),
            )
        }
        "ru.edo.on_docnpno_503.emit" => {
            let inv = edo::on_docnpno_503_knd1184076::Inventory {
                file_id: crate::json::req_str(obj, "fileId")?,
                date_iso: crate::json::req_str(obj, "date")?,
                document_elements: crate::json::req_str(obj, "documentElements")?,
            };
            let (filename, bytes) = inv.encode_cp1251()?;
            (
                filename.clone(),
                crate::json::jcs_obj(&[
                    ("filename", JVal::Str(filename)),
                    ("xmlCp1251Hex", JVal::Str(hex_encode(&bytes))),
                ]),
            )
        }
        "ru.bank.bic_key_515.validate" => {
            let bic = crate::json::opt_str(obj, "bic")?.unwrap_or("");
            let account = crate::json::opt_str(obj, "account")?.unwrap_or("");
            let inn = crate::json::opt_str(obj, "inn")?.unwrap_or("");
            let uin = crate::json::opt_str(obj, "uin")?.unwrap_or("0");
            let cust_ok = if bic.is_empty() || account.is_empty() {
                true
            } else {
                bank::bic_key_515::valid_customer_account(bic, account)
            };
            let inn_ok = if inn.is_empty() {
                true
            } else {
                bank::bic_key_515::valid_inn(inn)
            };
            let uin_ok = bank::bic_key_515::valid_uin(uin);
            (
                "bic_key_515".into(),
                crate::json::jcs_obj(&[
                    ("customerAccountValid", JVal::Bool(cust_ok)),
                    ("innValid", JVal::Bool(inn_ok)),
                    ("uinValid", JVal::Bool(uin_ok)),
                ]),
            )
        }
        "ru.bank.order_58n.vzs" => {
            let rules =
                bank::order_58n_loader::PaymentRules::from_catalog_jcs(&req.policy_snapshot_json)?;
            let minor = crate::json::req_minor_str(obj, "minor")?;
            let currency = crate::json::req_str(obj, "currency")?;
            let marker = rules.vzs(minor, currency)?;
            (
                "vzs".into(),
                crate::json::jcs_obj(&[("marker", JVal::Str(marker))]),
            )
        }
        "ru.bank.acquiring_5703.settle" => {
            let slip = bank::ru_acquiring_5703::AcquiringSlipInput {
                gross_minor: crate::json::req_minor_str(obj, "grossMinor")?,
                fee_minor: crate::json::req_minor_str(obj, "feeMinor")?,
                currency: crate::json::req_str(obj, "currency")?.into(),
                is_sbp: crate::json::req_bool(obj, "isSbp")?,
            };
            let out =
                bank::ru_acquiring_5703::compute_settlement(&req.effective_date, &slip, None)?;
            (
                "acquiring_5703".into(),
                crate::json::jcs_obj(&[(
                    "entryCount",
                    JVal::Int(i64::try_from(out.entries.len()).unwrap_or(0)),
                )]),
            )
        }
        "ru.eaeu.statform.emit" => {
            let policy = eaeu::EaeuCompliancePolicy::from_jcs(&req.policy_snapshot_json)?;
            let country = crate::json::req_str(obj, "countryCode")?.into();
            let currency = crate::json::req_str(obj, "currency")?.into();
            let tnved = crate::json::req_str(obj, "tnved10")?.into();
            let weight = crate::json::req_i64(obj, "grossWeightMg")?;
            let invoice = crate::json::req_minor_str(obj, "invoiceMinor")?;
            let qty = crate::json::req_i64(obj, "qtyMicro")?;
            let fx_num = crate::json::req_i64(obj, "fxNum")?;
            let fx_den = crate::json::req_i64(obj, "fxDen")?;
            let pkgs = eaeu::statform_xml::generate_statform_packages(
                &policy,
                (
                    crate::json::req_str(obj, "declarantInn")?,
                    crate::json::req_str(obj, "declarantName")?,
                ),
                (
                    crate::json::req_str(obj, "reportingMonth")?,
                    eaeu::Direction::Export,
                    None,
                ),
                &[eaeu::statform_xml::StatFormLineInput {
                    country_code: country,
                    currency,
                    tnved_10: tnved,
                    gross_weight_mg: weight,
                    invoice_minor: invoice,
                    qty_micro: qty,
                    fx_num,
                    fx_den,
                }],
            )?;
            let first = pkgs
                .first()
                .ok_or_else(|| PackErr::invalid("no statform package emitted"))?;
            (
                "statform_1".into(),
                crate::json::jcs_obj(&[("xmlUtf8Hex", JVal::Str(hex_encode(&first.xml_bytes)))]),
            )
        }
        _ => {
            return Err(PackErr::invalid(
                "unknown aifina:localization@2.0.0 operation_code",
            ));
        }
    };
    let summary_jcs = crate::json::jcs_obj(&[
        ("operationCode", JVal::Str(req.operation_code.clone())),
        ("itemCount", JVal::Int(1)),
    ]);
    Ok(LocalizationBatchResponse {
        pack_version: "ru-2.0.0".into(),
        items: alloc::vec![LocalizationEvalItem {
            item_key,
            result_jcs,
            rule_trace_sha256: "0".repeat(64),
        }],
        summary_jcs,
    })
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
