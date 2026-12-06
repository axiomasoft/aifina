//! C11 Native Assets FFI shell (`libaifina_ffi`) implementing `include/aifina_rs_ffi.h`.
//!
//! Exports **exactly 15 C11 symbols** (`#[unsafe(no_mangle)] pub extern "C" fn`) under
//! `#![deny(unsafe_code)]` with mandatory `// SAFETY:` comments, null-pointer guards, zeroize on
//! buffer release, and `std::panic::catch_unwind` -> `AIFINA_RS_ERR_PANIC_CAUGHT (255)` in
//! `--release` (`panic = "unwind"`).

#![deny(unsafe_code)]

pub mod pkcs11_bridge;
pub mod storage_safety_gate;

use std::collections::BTreeMap;
use std::ffi::{CStr, c_char};
use std::io::{Cursor, Read};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;
use std::ptr;

use aifina_crypto_gost::{
    CadesTargetProfile, CprrStatusEvidence, MchdDelegationLink, MchdValidationRequest,
    MchdVerdictKind, TspOcspEvidenceBundle, enhance_cades, validate_mchd_003,
};
use aifina_olap::execute_olap_query;
use aifina_render::{
    AifinaRsXlsxWriter as InnerXlsxWriter, DocKind, EmbeddedXmlAttachment, PdfaProfile,
    RenderTypstPdfaRequest, StampMode, TypstTemplateBundle, compile_pdfa,
};
use aifina_wasm_host::{global_kill_switch, run_wasm_hook};
use aifina_xml_xsd::{
    AfmigUnpackPolicy, CalamineParseOptions, XsdCatalogPack, XsdValidationOptions,
    XsdValidationReport, decode_xml_1c_lenient, inspect_enterprise_data_xml,
    parse_calamine_to_ndjson, parse_client_bank_1c, unpack_afmig_bytes,
    unpack_afmig_file_to_staging_dir, validate_xml_xsd_with_report,
};
use quick_xml::Reader as QuickXmlReader;
use quick_xml::events::Event as QuickXmlEvent;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-ffi";

/// C11 FFI success status (`0`).
pub const AIFINA_RS_OK: i32 = 0;
/// Null pointer passed across C11 FFI (`1`).
pub const AIFINA_RS_ERR_NULL_PTR: i32 = 1;
/// Invalid UTF-8 C string (`2`).
pub const AIFINA_RS_ERR_INVALID_UTF8: i32 = 2;
/// Invalid JCS/JSON input (`3`).
pub const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
/// MChD 003 validation failed (`42`).
pub const AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED: i32 = 42;
/// Internal Rust panic intercepted by `catch_unwind` (`255`).
pub const AIFINA_RS_ERR_PANIC_CAUGHT: i32 = 255;

/// Control op_code for `aifina_rs_call_unary` exposing the process-wide WASM `KillSwitch` (`ADR-070`, M3).
pub const AIFINA_OP_WASM_KILL_SWITCH: u16 = 0x0402;
/// Diagnostic fault-injection op_code for `aifina_rs_call_unary` proving `--release` `catch_unwind`.
pub const AIFINA_OP_DIAG_FAULT_INJECT_PANIC: u16 = 0xFFFF;

/// Borrowed read-only byte slice passed from Dart across the C11 ABI (`AifinaRsSlice`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AifinaRsSlice {
    /// Pointer to borrowed bytes (may be null when `len == 0`).
    pub ptr: *const u8,
    /// Byte length of the slice.
    pub len: usize,
}

/// Callee-allocated byte buffer transferred across the C11 ABI (`AifinaRsBuffer`, 32B on 64-bit).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AifinaRsBuffer {
    /// Heap pointer allocated by Rust; must be freed via `aifina_rs_free_buffer`.
    pub ptr: *mut u8,
    /// Valid byte length.
    pub len: usize,
    /// Allocated capacity.
    pub cap: usize,
    /// Status code mirrored into buffer metadata.
    pub status_code: i32,
    /// Explicit zero padding (zero implicit ABI padding).
    pub _reserved: u32,
}

/// Opaque streaming ZIP64 `.xlsx` writer handle (`AifinaRsXlsxWriter` in `aifina_rs_ffi.h`).
pub struct AifinaRsXlsxWriter {
    inner: InnerXlsxWriter,
    pending_initial_chunk: Vec<u8>,
}

const _: () = assert!(
    std::mem::size_of::<AifinaRsSlice>() == 2 * std::mem::size_of::<usize>(),
    "AifinaRsSlice ABI size mismatch"
);
const _: () = assert!(
    std::mem::size_of::<AifinaRsBuffer>() == 3 * std::mem::size_of::<usize>() + 8,
    "AifinaRsBuffer ABI size mismatch (32B on 64-bit)"
);

impl AifinaRsBuffer {
    /// Empty null buffer with explicit status code.
    #[must_use]
    pub const fn empty(status_code: i32) -> Self {
        Self {
            ptr: ptr::null_mut(),
            len: 0,
            cap: 0,
            status_code,
            _reserved: 0,
        }
    }

    /// Transfers ownership of a `Vec<u8>` into a C11 `AifinaRsBuffer`.
    #[must_use]
    pub fn from_vec(mut data: Vec<u8>, status_code: i32) -> Self {
        let ptr = data.as_mut_ptr();
        let len = data.len();
        let cap = data.capacity();
        std::mem::forget(data);
        Self {
            ptr,
            len,
            cap,
            status_code,
            _reserved: 0,
        }
    }
}

/// Splits one or more concatenated ASN.1 DER SEQUENCE elements (e.g. a trusted root CA bundle).
fn split_der_concatenated(raw: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 2 <= raw.len() {
        let len_byte = raw[pos + 1];
        let (header_len, body_len) = if (len_byte & 0x80) == 0 {
            (2usize, usize::from(len_byte))
        } else {
            let num_octets = usize::from(len_byte & 0x7F);
            if num_octets == 0 || num_octets > 4 || pos + 2 + num_octets > raw.len() {
                out.push(raw[pos..].to_vec());
                return out;
            }
            let mut body = 0usize;
            for b in &raw[pos + 2..pos + 2 + num_octets] {
                body = (body << 8) | usize::from(*b);
            }
            (2 + num_octets, body)
        };
        let end = pos.saturating_add(header_len).saturating_add(body_len);
        if end > raw.len() {
            out.push(raw[pos..].to_vec());
            return out;
        }
        out.push(raw[pos..end].to_vec());
        pos = end;
    }
    out
}

/// Safely borrows a caller-owned `AifinaRsSlice`.
#[allow(unsafe_code)]
fn slice_from_ffi<'a>(s: AifinaRsSlice) -> Result<&'a [u8], i32> {
    if s.len == 0 {
        return Ok(&[]);
    }
    if s.ptr.is_null() {
        return Err(AIFINA_RS_ERR_NULL_PTR);
    }
    // SAFETY: Caller guarantees `s.ptr` is valid for reads of `s.len` bytes for the duration of
    // this synchronous C call per `aifina_rs_ffi.h` ABI invariant #2.
    Ok(unsafe { std::slice::from_raw_parts(s.ptr, s.len) })
}

/// Safely borrows a NUL-terminated UTF-8 C string.
#[allow(unsafe_code)]
fn str_from_c_ptr<'a>(ptr: *const c_char) -> Result<&'a str, i32> {
    if ptr.is_null() {
        return Err(AIFINA_RS_ERR_NULL_PTR);
    }
    // SAFETY: Caller guarantees `ptr` points to a valid NUL-terminated C string for the duration
    // of this synchronous C call.
    let cstr = unsafe { CStr::from_ptr(ptr) };
    cstr.to_str().map_err(|_| AIFINA_RS_ERR_INVALID_UTF8)
}

/// Safely borrows an optional NUL-terminated UTF-8 C string (`NULL -> Ok(None)`).
#[allow(unsafe_code)]
fn opt_str_from_c_ptr<'a>(ptr: *const c_char) -> Result<Option<&'a str>, i32> {
    if ptr.is_null() {
        return Ok(None);
    }
    // SAFETY: Non-null `ptr` is guaranteed by the caller to be a valid NUL-terminated C string.
    let cstr = unsafe { CStr::from_ptr(ptr) };
    cstr.to_str()
        .map(Some)
        .map_err(|_| AIFINA_RS_ERR_INVALID_UTF8)
}

/// Writes an owned `AifinaRsBuffer` into an optional caller out-pointer.
#[allow(unsafe_code)]
fn write_out_buffer(out: *mut AifinaRsBuffer, buf: AifinaRsBuffer) {
    if !out.is_null() {
        // SAFETY: Caller guarantees `out` is a valid, aligned writable pointer to `AifinaRsBuffer`.
        unsafe {
            out.write(buf);
        }
    } else if !buf.ptr.is_null() {
        aifina_rs_free_buffer(buf);
    }
}

/// Writes a nullable `AifinaRsXlsxWriter` pointer into a validated non-null out-pointer.
#[allow(unsafe_code)]
fn write_out_writer(out: *mut *mut AifinaRsXlsxWriter, val: *mut AifinaRsXlsxWriter) {
    // SAFETY: Caller verified `out` is non-null and aligned per `aifina_rs_ffi.h`.
    unsafe {
        out.write(val);
    }
}

/// Borrows a mutable reference to an active `AifinaRsXlsxWriter` created by `aifina_rs_xlsx_begin`.
#[allow(unsafe_code)]
fn borrow_writer_mut<'a>(writer: *mut AifinaRsXlsxWriter) -> &'a mut AifinaRsXlsxWriter {
    // SAFETY: Caller verified `writer` is non-null and holds exclusive access during this C call.
    unsafe { &mut *writer }
}

/// Reclaims ownership of a `Box<AifinaRsXlsxWriter>` created by `aifina_rs_xlsx_begin`.
#[allow(unsafe_code)]
fn reclaim_writer_box(writer: *mut AifinaRsXlsxWriter) -> Box<AifinaRsXlsxWriter> {
    // SAFETY: Caller verified `writer` is non-null and consumes it at most once (`finish`/`abort`).
    unsafe { Box::from_raw(writer) }
}

fn write_jcs_out<T: serde::Serialize>(out: *mut AifinaRsBuffer, val: &T, status_code: i32) {
    if let Ok(json) = serde_jcs::to_string(val) {
        write_out_buffer(
            out,
            AifinaRsBuffer::from_vec(json.into_bytes(), status_code),
        );
    } else {
        write_out_buffer(out, AifinaRsBuffer::empty(status_code));
    }
}

// ============================================================================
// 1. Memory Deallocation (Symbol #1 of 15)
// ============================================================================

/// Releases a buffer previously allocated by any `aifina_rs_*` function and zeroizes its bytes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_free_buffer(buffer: AifinaRsBuffer) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !buffer.ptr.is_null() && buffer.cap > 0 {
            // SAFETY: `buffer` was originally allocated by `AifinaRsBuffer::from_vec` using Rust's
            // global allocator with exact `(ptr, len, cap)` and is freed at most once per ABI law.
            let mut reclaimed = unsafe { Vec::from_raw_parts(buffer.ptr, buffer.len, buffer.cap) };
            reclaimed.zeroize();
            drop(reclaimed);
        }
    }));
}

// ============================================================================
// 2. Standalone SQLite `StorageSafetyGate` (Symbol #2 of 15)
// ============================================================================

/// C11 FFI entrypoint for the 4-step `StorageSafetyGate` (`ADR-005`, pre-`sqlite3_open_v2`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_check_storage_safety(
    db_utf8_path: *const c_char,
    acquire_exclusive_lock: bool,
    out_diagnostic_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let path_str = match str_from_c_ptr(db_utf8_path) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_diagnostic_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        match storage_safety_gate::check_storage_safety(Path::new(path_str), acquire_exclusive_lock)
        {
            Ok(report) => {
                write_jcs_out(out_diagnostic_jcs, &report, AIFINA_RS_OK);
                AIFINA_RS_OK
            }
            Err(err) => {
                let code = err.ffi_status_code();
                let diag = storage_safety_gate::StorageSafetyReport {
                    safe: false,
                    status_code: code,
                    canonical_db_path: path_str.to_owned(),
                    lock_path: None,
                    exclusive_lock_acquired: false,
                    detected_fs: "blocked".to_owned(),
                    reason: Some(err.to_string()),
                };
                write_jcs_out(out_diagnostic_jcs, &diag, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_diagnostic_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

// ============================================================================
// 3. Typst 0.15.1 PDF/A & Streaming ZIP64 `.xlsx` (Symbols #3..#7 of 15)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
struct FfiTypstBundleSpec {
    #[serde(default = "default_typst_doc_id")]
    doc_id: String,
    #[serde(default = "default_typst_revision")]
    revision: u64,
    #[serde(default)]
    doc_kind: Option<DocKind>,
    #[serde(default)]
    stamp_mode: Option<StampMode>,
    #[serde(default)]
    main_typ: Option<String>,
    #[serde(default)]
    template_id: Option<String>,
    #[serde(default)]
    virtual_files_hex: BTreeMap<String, String>,
    #[serde(default)]
    embedded_xml_filename: Option<String>,
}

fn default_typst_doc_id() -> String {
    "aifina-doc".to_owned()
}

const fn default_typst_revision() -> u64 {
    1
}

fn execute_render_typst_pdfa(
    template_bundle: &[u8],
    inputs_jcs: &[u8],
    embedded_xml: &[u8],
    pdfa_profile: u8,
) -> Result<(Vec<u8>, serde_json::Value), (i32, String)> {
    let profile = PdfaProfile::from_ffi_u8(pdfa_profile).map_err(|_| {
        (
            aifina_render::AIFINA_RS_ERR_PDFA_CONFORMANCE_FAILED,
            format!("invalid pdfa_profile {pdfa_profile}; expected 2 (PDF/A-2u) or 3 (PDF/A-3u)"),
        )
    })?;

    let trimmed = std::str::from_utf8(template_bundle)
        .map_err(|_| {
            (
                AIFINA_RS_ERR_INVALID_UTF8,
                "template_bundle must be valid UTF-8".to_owned(),
            )
        })?
        .trim();

    let (doc_id, revision, doc_kind, stamp_mode, main_typ, virtual_files, xml_name) = if trimmed
        .starts_with('{')
    {
        let parsed: FfiTypstBundleSpec = serde_json::from_str(trimmed).map_err(|err| {
            (
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                format!("invalid template_bundle JSON: {err}"),
            )
        })?;
        let mut vfiles = BTreeMap::new();
        for (k, v_hex) in parsed.virtual_files_hex {
            let bytes = hex::decode(&v_hex).map_err(|_| {
                (
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    format!("invalid hex in virtual_files_hex['{k}']"),
                )
            })?;
            vfiles.insert(k, bytes);
        }
        if let Some(tid) = parsed.template_id.as_deref()
            && (tid.contains("@preview") || tid.contains(".."))
        {
            return Err((
                aifina_render::AIFINA_RS_ERR_TYPST_COMPILE_FAILED,
                format!("forbidden sandbox template_id '{tid}'"),
            ));
        }
        let main = match parsed.main_typ {
            Some(m) if !m.trim().is_empty() => m,
            _ => {
                let tid = parsed.template_id.as_deref().unwrap_or("<missing>");
                return Err((
                    aifina_render::AIFINA_RS_ERR_TYPST_COMPILE_FAILED,
                    format!(
                        "template '{tid}' not found in .atcp template bundle: explicit main_typ source is required (synthetic fallback templates are forbidden)"
                    ),
                ));
            }
        };
        (
            parsed.doc_id,
            parsed.revision,
            parsed.doc_kind.unwrap_or(DocKind::Osv),
            parsed.stamp_mode.unwrap_or(StampMode::None),
            main,
            vfiles,
            parsed
                .embedded_xml_filename
                .unwrap_or_else(|| "ON_NSCHFDOPPR_5_03.xml".to_owned()),
        )
    } else {
        if trimmed.is_empty() {
            return Err((
                aifina_render::AIFINA_RS_ERR_TYPST_COMPILE_FAILED,
                "empty Typst template".to_owned(),
            ));
        }
        (
            default_typst_doc_id(),
            default_typst_revision(),
            DocKind::Osv,
            StampMode::None,
            trimmed.to_owned(),
            BTreeMap::new(),
            "ON_NSCHFDOPPR_5_03.xml".to_owned(),
        )
    };

    let embedded = if embedded_xml.is_empty() {
        None
    } else {
        Some(EmbeddedXmlAttachment {
            filename: xml_name,
            bytes: embedded_xml.to_vec(),
        })
    };

    let req = RenderTypstPdfaRequest {
        doc_id,
        revision,
        doc_kind,
        stamp_mode,
        profile,
        template_bundle: TypstTemplateBundle {
            main_typ,
            virtual_files,
            custom_fonts: None,
        },
        inputs_jcs: inputs_jcs.to_vec(),
        embedded_xml_win1251: embedded,
    };

    let artifact = compile_pdfa(&req).map_err(|err| (err.ffi_status_code(), err.to_string()))?;
    let sha256_hex = hex::encode(Sha256::digest(&artifact.pdf_bytes));
    let diag = serde_json::json!({
        "blake3_hex": artifact.blake3_hex,
        "deterministic_ident_hex": artifact.deterministic_ident_hex,
        "elapsed_micros": artifact.elapsed_micros,
        "page_count": artifact.page_count,
        "profile": artifact.profile.label(),
        "sha256_hex": sha256_hex,
    });
    Ok((artifact.pdf_bytes, diag))
}

/// C11 FFI entrypoint for deterministic Typst 0.15.1 `PDF/A-2u` / `PDF/A-3u` compilation (`0x0101`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_render_typst_pdfa(
    template_bundle: AifinaRsSlice,
    inputs_jcs: AifinaRsSlice,
    embedded_xml_win1251: AifinaRsSlice,
    pdfa_profile: u8,
    out_pdf_bytes: *mut AifinaRsBuffer,
    out_diagnostic_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_pdf_bytes.is_null() {
            write_out_buffer(
                out_diagnostic_jcs,
                AifinaRsBuffer::empty(AIFINA_RS_ERR_NULL_PTR),
            );
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let tpl = match slice_from_ffi(template_bundle) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_pdf_bytes, AifinaRsBuffer::empty(code));
                write_out_buffer(out_diagnostic_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let inputs = match slice_from_ffi(inputs_jcs) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_pdf_bytes, AifinaRsBuffer::empty(code));
                write_out_buffer(out_diagnostic_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let xml = match slice_from_ffi(embedded_xml_win1251) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_pdf_bytes, AifinaRsBuffer::empty(code));
                write_out_buffer(out_diagnostic_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        match execute_render_typst_pdfa(tpl, inputs, xml, pdfa_profile) {
            Ok((pdf_bytes, diag)) => {
                write_out_buffer(
                    out_pdf_bytes,
                    AifinaRsBuffer::from_vec(pdf_bytes, AIFINA_RS_OK),
                );
                write_jcs_out(out_diagnostic_jcs, &diag, AIFINA_RS_OK);
                AIFINA_RS_OK
            }
            Err((code, msg)) => {
                write_out_buffer(out_pdf_bytes, AifinaRsBuffer::empty(code));
                let err_obj = serde_json::json!({ "error": msg, "status_code": code });
                write_jcs_out(out_diagnostic_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_pdf_bytes,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        write_out_buffer(
            out_diagnostic_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

/// Opens a streaming ZIP64 `.xlsx` writer session (`0x0102` begin).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_xlsx_begin(
    workbook_spec_jcs: AifinaRsSlice,
    nullable_output_utf8_path: *const c_char,
    out_writer: *mut *mut AifinaRsXlsxWriter,
    out_diagnostic_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_writer.is_null() {
            write_out_buffer(
                out_diagnostic_jcs,
                AifinaRsBuffer::empty(AIFINA_RS_ERR_NULL_PTR),
            );
            return AIFINA_RS_ERR_NULL_PTR;
        }
        write_out_writer(out_writer, ptr::null_mut());

        let spec = match slice_from_ffi(workbook_spec_jcs) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_diagnostic_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let output_path = match opt_str_from_c_ptr(nullable_output_utf8_path) {
            Ok(p) => p,
            Err(code) => {
                write_out_buffer(out_diagnostic_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        match InnerXlsxWriter::begin(spec, output_path.map(Path::new)) {
            Ok((inner, initial_chunk)) => {
                let boxed = Box::new(AifinaRsXlsxWriter {
                    inner,
                    pending_initial_chunk: initial_chunk,
                });
                let raw = Box::into_raw(boxed);
                write_out_writer(out_writer, raw);
                let diag = serde_json::json!({ "status": "opened", "status_code": AIFINA_RS_OK });
                write_jcs_out(out_diagnostic_jcs, &diag, AIFINA_RS_OK);
                AIFINA_RS_OK
            }
            Err(err) => {
                let code = err.ffi_status_code();
                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                write_jcs_out(out_diagnostic_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_diagnostic_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

/// Appends a bounded batch of NDJSON rows (`<= 256 KiB` / `<= 1 000` rows) to the XLSX stream.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_xlsx_push_batch(
    writer: *mut AifinaRsXlsxWriter,
    rows_ndjson_batch: AifinaRsSlice,
    out_zip_chunk: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if writer.is_null() || out_zip_chunk.is_null() {
            write_out_buffer(out_zip_chunk, AifinaRsBuffer::empty(AIFINA_RS_ERR_NULL_PTR));
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let batch = match slice_from_ffi(rows_ndjson_batch) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_zip_chunk, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        let handle = borrow_writer_mut(writer);
        match handle.inner.push_batch(batch) {
            Ok(mut chunk) => {
                let combined = if handle.pending_initial_chunk.is_empty() {
                    chunk
                } else {
                    let mut initial = std::mem::take(&mut handle.pending_initial_chunk);
                    initial.append(&mut chunk);
                    initial
                };
                write_out_buffer(
                    out_zip_chunk,
                    AifinaRsBuffer::from_vec(combined, AIFINA_RS_OK),
                );
                AIFINA_RS_OK
            }
            Err(err) => {
                let code = err.ffi_status_code();
                write_out_buffer(out_zip_chunk, AifinaRsBuffer::empty(code));
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_zip_chunk,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

/// Finalizes the ZIP64 `.xlsx` stream, frees `writer`, and returns final chunk + JCS statistics.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_xlsx_finish(
    writer: *mut AifinaRsXlsxWriter,
    out_final_zip_chunk: *mut AifinaRsBuffer,
    out_stats_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if writer.is_null() || out_final_zip_chunk.is_null() {
            write_out_buffer(
                out_final_zip_chunk,
                AifinaRsBuffer::empty(AIFINA_RS_ERR_NULL_PTR),
            );
            write_out_buffer(out_stats_jcs, AifinaRsBuffer::empty(AIFINA_RS_ERR_NULL_PTR));
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let boxed = reclaim_writer_box(writer);
        let mut initial = boxed.pending_initial_chunk;
        match boxed.inner.finish() {
            Ok((mut final_chunk, stats)) => {
                let combined = if initial.is_empty() {
                    final_chunk
                } else {
                    initial.append(&mut final_chunk);
                    initial
                };
                write_out_buffer(
                    out_final_zip_chunk,
                    AifinaRsBuffer::from_vec(combined, AIFINA_RS_OK),
                );
                write_jcs_out(out_stats_jcs, &stats, AIFINA_RS_OK);
                AIFINA_RS_OK
            }
            Err(err) => {
                let code = err.ffi_status_code();
                write_out_buffer(out_final_zip_chunk, AifinaRsBuffer::empty(code));
                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                write_jcs_out(out_stats_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_final_zip_chunk,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        write_out_buffer(
            out_stats_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

/// Aborts an in-progress XLSX export, unlinks partial files, and frees `writer` (safe no-op if NULL).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_xlsx_abort(writer: *mut AifinaRsXlsxWriter) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !writer.is_null() {
            let boxed = reclaim_writer_box(writer);
            boxed.inner.abort();
        }
    }));
}

// ============================================================================
// 4. Offline FNS/SFR XML & XSD Structural Validator (Symbol #8 of 15)
// ============================================================================

fn normalize_xml_encoding_label(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase().replace('_', "-");
    match lower.as_str() {
        "utf8" | "utf-8" | "utf-8-bom" => "utf-8".to_owned(),
        "windows-1251" | "win1251" | "cp1251" | "cp-1251" => "windows-1251".to_owned(),
        "ibm866" | "cp866" | "cp-866" | "866" | "dos" => "ibm866".to_owned(),
        other => other.to_owned(),
    }
}

fn filter_catalog_strict_schema(
    base: XsdCatalogPack,
    requested_id: &str,
) -> Result<(XsdCatalogPack, String), (i32, String)> {
    let req = requested_id.trim();
    if let Some((k, s)) = base
        .schemas
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(req))
    {
        let mut filtered = XsdCatalogPack::default();
        filtered.schemas.insert(k.clone(), s.clone());
        return Ok((filtered, k.clone()));
    }
    let matches: Vec<(String, _)> = base
        .schemas
        .iter()
        .filter(|(_, s)| s.schema_id.eq_ignore_ascii_case(req))
        .map(|(k, s)| (k.clone(), s.clone()))
        .collect();
    if matches.len() == 1 {
        let (k, s) = matches[0].clone();
        let mut filtered = XsdCatalogPack::default();
        filtered.schemas.insert(k.clone(), s);
        return Ok((filtered, k));
    }
    Err((
        aifina_xml_xsd::AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION,
        format!("requested XSD schema '{req}' not found in .atcp catalog pack"),
    ))
}

/// Shared strict XML/XSD validator honoring explicit `schema_id` and `expected_encoding` (M9).
fn execute_validate_xml_xsd(
    xml: &[u8],
    pack_bytes: &[u8],
) -> Result<(XsdValidationReport, i32), (i32, String)> {
    let mut explicit_schema_id: Option<String> = None;
    let mut expected_encoding: Option<String> = None;

    let base_catalog = if pack_bytes.is_empty() {
        XsdCatalogPack::builtin_fns_sfr_baseline()
    } else {
        let trimmed_start = pack_bytes
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .unwrap_or(0);
        let head = &pack_bytes[trimmed_start..];
        if head.starts_with(b"<") {
            XsdCatalogPack::from_bytes(pack_bytes)
                .map_err(|e| (e.ffi_status_code(), e.to_string()))?
        } else if head.starts_with(b"{") {
            let val: serde_json::Value = serde_json::from_slice(pack_bytes).map_err(|e| {
                (
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    format!("invalid XSD validation envelope JSON: {e}"),
                )
            })?;
            let is_envelope = val.get("schema_id").is_some()
                || val.get("expected_encoding").is_some()
                || val.get("catalog_pack").is_some();
            if is_envelope {
                explicit_schema_id = val
                    .get("schema_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                expected_encoding = val
                    .get("expected_encoding")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                if let Some(cp) = val.get("catalog_pack") {
                    if cp.is_null() {
                        XsdCatalogPack::builtin_fns_sfr_baseline()
                    } else if let Some(s) = cp.as_str() {
                        XsdCatalogPack::from_bytes(s.as_bytes())
                            .map_err(|e| (e.ffi_status_code(), e.to_string()))?
                    } else {
                        let cp_bytes = serde_json::to_vec(cp).map_err(|e| {
                            (
                                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                                format!("invalid catalog_pack JSON: {e}"),
                            )
                        })?;
                        XsdCatalogPack::from_bytes(&cp_bytes)
                            .map_err(|e| (e.ffi_status_code(), e.to_string()))?
                    }
                } else if val.get("schemas").is_some() {
                    XsdCatalogPack::from_bytes(pack_bytes)
                        .map_err(|e| (e.ffi_status_code(), e.to_string()))?
                } else {
                    XsdCatalogPack::builtin_fns_sfr_baseline()
                }
            } else {
                XsdCatalogPack::from_bytes(pack_bytes)
                    .map_err(|e| (e.ffi_status_code(), e.to_string()))?
            }
        } else {
            // Plain schema identifier string (e.g. "ON_NSCHFDOPPR@5.03").
            let raw_id = std::str::from_utf8(pack_bytes)
                .map_err(|_| {
                    (
                        AIFINA_RS_ERR_INVALID_UTF8,
                        "xsd_catalog_pack schema identifier must be valid UTF-8".to_owned(),
                    )
                })?
                .trim();
            if !raw_id.is_empty() {
                explicit_schema_id = Some(raw_id.to_owned());
            }
            XsdCatalogPack::builtin_fns_sfr_baseline()
        }
    };

    let (catalog, schema_key) = if let Some(ref req_schema) = explicit_schema_id {
        let (filtered, matched_key) = filter_catalog_strict_schema(base_catalog, req_schema)?;
        (filtered, Some(matched_key))
    } else {
        (base_catalog, None)
    };

    let opts = XsdValidationOptions {
        schema_key,
        extract_cells: true,
    };
    let report = validate_xml_xsd_with_report(xml, &catalog, &opts)
        .map_err(|e| (e.ffi_status_code(), e.to_string()))?;

    if let Some(ref exp_enc) = expected_encoding {
        let norm_exp = normalize_xml_encoding_label(exp_enc);
        let norm_det = normalize_xml_encoding_label(&report.detected_encoding);
        if norm_exp != norm_det {
            return Err((
                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                format!(
                    "XML encoding mismatch: expected '{norm_exp}', detected '{}'",
                    report.detected_encoding
                ),
            ));
        }
    }

    let code = if report.valid {
        AIFINA_RS_OK
    } else {
        aifina_xml_xsd::AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    };
    Ok((report, code))
}

/// C11 FFI entrypoint for offline FNS/SFR XML/XSD validation (`AIFINA_OP_VALIDATE_XML_XSD = 0x0201`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_validate_xml_xsd(
    xml_bytes: AifinaRsSlice,
    xsd_catalog_pack: AifinaRsSlice,
    out_report_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_report_jcs.is_null() {
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let xml = match slice_from_ffi(xml_bytes) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_report_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let pack_bytes = match slice_from_ffi(xsd_catalog_pack) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_report_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        match execute_validate_xml_xsd(xml, pack_bytes) {
            Ok((report, code)) => {
                write_jcs_out(out_report_jcs, &report, code);
                code
            }
            Err((code, msg)) => {
                let err_obj = serde_json::json!({ "error": msg, "status_code": code });
                write_jcs_out(out_report_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_report_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

// ============================================================================
// 5. Split GOST UKEP & MChD 003 Validation (Symbols #9..#10 of 15)
// ============================================================================

/// C11 FFI entrypoint for `Split CAdES Enhancement` (`CAdES-X Long Type 1` / `CAdES-A`, `0x0301`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_enhance_cades_x_long(
    content_bytes: AifinaRsSlice,
    cades_bes_der: AifinaRsSlice,
    tsp_ocsp_bundle_jcs: AifinaRsSlice,
    target_profile: u8,
    out_cades_der: *mut AifinaRsBuffer,
    out_audit_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_cades_der.is_null() {
            write_out_buffer(out_audit_jcs, AifinaRsBuffer::empty(AIFINA_RS_ERR_NULL_PTR));
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let content = match slice_from_ffi(content_bytes) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_cades_der, AifinaRsBuffer::empty(code));
                write_out_buffer(out_audit_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let bes = match slice_from_ffi(cades_bes_der) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_cades_der, AifinaRsBuffer::empty(code));
                write_out_buffer(out_audit_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let bundle_raw = match slice_from_ffi(tsp_ocsp_bundle_jcs) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_cades_der, AifinaRsBuffer::empty(code));
                write_out_buffer(out_audit_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        let profile = match CadesTargetProfile::from_u8(target_profile) {
            Ok(p) => p,
            Err(err) => {
                let code = err.ffi_status_code();
                write_out_buffer(out_cades_der, AifinaRsBuffer::empty(code));
                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                write_jcs_out(out_audit_jcs, &err_obj, code);
                return code;
            }
        };
        let bundle: TspOcspEvidenceBundle = match serde_json::from_slice(bundle_raw) {
            Ok(b) => b,
            Err(err) => {
                write_out_buffer(
                    out_cades_der,
                    AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                );
                let err_obj = serde_json::json!({
                    "error": format!("invalid tsp_ocsp_bundle_jcs: {err}"),
                    "status_code": AIFINA_RS_ERR_INVALID_JCS_INPUT,
                });
                write_jcs_out(out_audit_jcs, &err_obj, AIFINA_RS_ERR_INVALID_JCS_INPUT);
                return AIFINA_RS_ERR_INVALID_JCS_INPUT;
            }
        };

        match enhance_cades(content, bes, &bundle, profile) {
            Ok(res) => {
                write_out_buffer(
                    out_cades_der,
                    AifinaRsBuffer::from_vec(res.enhanced_cades_der, AIFINA_RS_OK),
                );
                write_jcs_out(out_audit_jcs, &res.audit, AIFINA_RS_OK);
                AIFINA_RS_OK
            }
            Err(err) => {
                let code = err.ffi_status_code();
                write_out_buffer(out_cades_der, AifinaRsBuffer::empty(code));
                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                write_jcs_out(out_audit_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_cades_der,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        write_out_buffer(
            out_audit_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

/// Hex-encoded parent MChD link supplied over JSON/JCS FFI.
#[derive(Debug, Clone, Deserialize)]
struct MchdDelegationLinkHex {
    xml_bytes_hex: String,
    detached_sig_der_hex: String,
    #[serde(default)]
    notarized: bool,
    #[serde(default)]
    cprr_evidence: Option<CprrStatusEvidence>,
}

/// Mandatory JSON/JCS context accepted by `aifina_rs_validate_mchd_003`.
#[derive(Debug, Clone, Deserialize)]
struct MchdFfiContext {
    #[serde(default)]
    required_authority_code: Option<String>,
    signer_inn_fl: String,
    signer_snils: String,
    t_precheck_utc_iso: String,
    #[serde(default)]
    t_tsp_utc_iso: Option<String>,
    #[serde(default)]
    deal_amount_minor_i64: Option<i64>,
    cprr_evidence: CprrStatusEvidence,
    #[serde(default)]
    intermediates_der_hex: Vec<String>,
    #[serde(default)]
    delegation_chain: Vec<MchdDelegationLinkHex>,
}

fn decode_mchd_ffi_request(
    xml: &[u8],
    sig: &[u8],
    roots: &[u8],
    as_of: &str,
    auth_code: &str,
) -> Result<MchdValidationRequest, (i32, String)> {
    let as_of_trim = as_of.trim();
    let auth_trim = auth_code.trim();

    let (ctx, plain_as_of, plain_auth) = if auth_trim.starts_with('{') {
        let parsed: MchdFfiContext = serde_json::from_str(auth_trim).map_err(|err| {
            (
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                format!("invalid MChD JSON context in required_authority_code: {err}"),
            )
        })?;
        (parsed, as_of_trim, "")
    } else if as_of_trim.starts_with('{') {
        let parsed: MchdFfiContext = serde_json::from_str(as_of_trim).map_err(|err| {
            (
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                format!("invalid MChD JSON context in as_of_utc_iso: {err}"),
            )
        })?;
        (parsed, "", auth_trim)
    } else {
        return Err((
            AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED,
            "MChD validation requires JSON context carrying mandatory signer_inn_fl, signer_snils, t_precheck_utc_iso, t_tsp_utc_iso, and cprr_evidence (or use aifina_rs_call_unary 0x0302)".to_owned(),
        ));
    };

    let t_tsp = ctx
        .t_tsp_utc_iso
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| (!plain_as_of.is_empty()).then_some(plain_as_of))
        .ok_or_else(|| {
            (
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "missing mandatory t_tsp_utc_iso in MChD context".to_owned(),
            )
        })?
        .to_owned();
    let t_precheck = ctx.t_precheck_utc_iso.trim().to_owned();
    if t_precheck.is_empty() {
        return Err((
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "missing mandatory t_precheck_utc_iso in MChD context".to_owned(),
        ));
    }
    if ctx.signer_inn_fl.trim().is_empty() || ctx.signer_snils.trim().is_empty() {
        return Err((
            AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED,
            "mandatory signer_inn_fl and signer_snils must be non-empty".to_owned(),
        ));
    }
    let req_auth = ctx
        .required_authority_code
        .unwrap_or_else(|| plain_auth.to_owned());

    let mut intermediates_der = Vec::with_capacity(ctx.intermediates_der_hex.len());
    for hex_cert in &ctx.intermediates_der_hex {
        let bytes = hex::decode(hex_cert).map_err(|_| {
            (
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "invalid hex in intermediates_der_hex".to_owned(),
            )
        })?;
        intermediates_der.push(bytes);
    }

    let mut delegation_chain = Vec::with_capacity(ctx.delegation_chain.len());
    for link in &ctx.delegation_chain {
        let xml_bytes = hex::decode(&link.xml_bytes_hex).map_err(|_| {
            (
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "invalid hex in delegation_chain.xml_bytes_hex".to_owned(),
            )
        })?;
        let detached_sig_der = hex::decode(&link.detached_sig_der_hex).map_err(|_| {
            (
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "invalid hex in delegation_chain.detached_sig_der_hex".to_owned(),
            )
        })?;
        delegation_chain.push(MchdDelegationLink {
            xml_bytes,
            detached_sig_der,
            notarized: link.notarized,
            cprr_evidence: link.cprr_evidence.clone(),
        });
    }

    Ok(MchdValidationRequest {
        mchd_xml_bytes: xml.to_vec(),
        mchd_detached_sig_der: sig.to_vec(),
        trusted_roots_der: split_der_concatenated(roots),
        intermediates_der,
        signer_inn_fl: ctx.signer_inn_fl,
        signer_snils: ctx.signer_snils,
        t_precheck_utc_iso: t_precheck,
        t_tsp_utc_iso: t_tsp,
        required_authority_code: req_auth,
        deal_amount_minor_i64: ctx.deal_amount_minor_i64,
        cprr_evidence: ctx.cprr_evidence,
        delegation_chain,
    })
}

/// C11 FFI entrypoint for 7-step `MChD 003` (`EMCHD_1`) validation (`0x0302`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_validate_mchd_003(
    mchd_xml_bytes: AifinaRsSlice,
    mchd_detached_sig_der: AifinaRsSlice,
    trusted_fns_roots_der: AifinaRsSlice,
    as_of_utc_iso: *const c_char,
    required_authority_code: *const c_char,
    out_verdict_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_verdict_jcs.is_null() {
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let xml = match slice_from_ffi(mchd_xml_bytes) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_verdict_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let sig = match slice_from_ffi(mchd_detached_sig_der) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_verdict_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let roots = match slice_from_ffi(trusted_fns_roots_der) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_verdict_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let as_of = match str_from_c_ptr(as_of_utc_iso) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_verdict_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let auth_code = match str_from_c_ptr(required_authority_code) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_verdict_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        let req = match decode_mchd_ffi_request(xml, sig, roots, as_of, auth_code) {
            Ok(r) => r,
            Err((code, msg)) => {
                let err_obj = serde_json::json!({ "error": msg, "status_code": code });
                write_jcs_out(out_verdict_jcs, &err_obj, code);
                return code;
            }
        };

        match validate_mchd_003(&req) {
            Ok(verdict) => {
                let code = if verdict.verdict == MchdVerdictKind::Valid {
                    AIFINA_RS_OK
                } else {
                    AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED
                };
                write_jcs_out(out_verdict_jcs, &verdict, code);
                code
            }
            Err(err) => {
                let code = err.ffi_status_code();
                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                write_jcs_out(out_verdict_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_verdict_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

// ============================================================================
// 6. Deterministic WASI 0.2 Hook Sandbox (Symbol #11 of 15)
// ============================================================================

/// C11 FFI entrypoint for the deterministic WASI 0.2 / Core WASM hook sandbox (`0x0401`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_run_wasm_hook(
    wasm_component_bytes: AifinaRsSlice,
    entrypoint_name: *const c_char,
    input_jcs: AifinaRsSlice,
    max_fuel: u64,
    max_memory_mib: u32,
    timeout_ms: u32,
    out_result_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_result_jcs.is_null() {
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let wasm = match slice_from_ffi(wasm_component_bytes) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_result_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let entry = match str_from_c_ptr(entrypoint_name) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_result_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let input = match slice_from_ffi(input_jcs) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_result_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        match run_wasm_hook(wasm, entry, input, max_fuel, max_memory_mib, timeout_ms) {
            Ok(res) => {
                write_jcs_out(out_result_jcs, &res, AIFINA_RS_OK);
                AIFINA_RS_OK
            }
            Err(err) => {
                let code = err.ffi_status_code();
                let err_obj = serde_json::json!({
                    "error": err.to_string(),
                    "status_code": code,
                    "timeout_outcome": err.timeout_outcome(),
                });
                write_jcs_out(out_result_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_result_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

// ============================================================================
// 7. Calamine Parser, 1C Unpacker, Arrow OLAP & Unified Dispatcher (Symbols #12..#15 of 15)
// ============================================================================

/// C11 FFI entrypoint for bounded `calamine` spreadsheet parsing (`0x0103`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_parse_calamine_sheet(
    workbook_bytes: AifinaRsSlice,
    parse_options_jcs: AifinaRsSlice,
    out_rows_ndjson: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_rows_ndjson.is_null() {
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let wb = match slice_from_ffi(workbook_bytes) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_rows_ndjson, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let opts_raw = match slice_from_ffi(parse_options_jcs) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_rows_ndjson, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let opts: CalamineParseOptions = if opts_raw.is_empty() {
            CalamineParseOptions::default()
        } else {
            match serde_json::from_slice(opts_raw) {
                Ok(o) => o,
                Err(_) => {
                    write_out_buffer(
                        out_rows_ndjson,
                        AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                    );
                    return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                }
            }
        };

        match parse_calamine_to_ndjson(wb, &opts) {
            Ok(ndjson) => {
                write_out_buffer(
                    out_rows_ndjson,
                    AifinaRsBuffer::from_vec(ndjson.into_bytes(), AIFINA_RS_OK),
                );
                AIFINA_RS_OK
            }
            Err(err) => {
                let code = err.ffi_status_code();
                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                write_jcs_out(out_rows_ndjson, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_rows_ndjson,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

/// C11 FFI entrypoint for streaming 1C `.afmig` container unpack & digest verification (`0x0202`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_unpack_1c_container(
    container_utf8_path: *const c_char,
    staging_dir_utf8_path: *const c_char,
    unpack_policy_jcs: AifinaRsSlice,
    out_manifest_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_manifest_jcs.is_null() {
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let container_path = match str_from_c_ptr(container_utf8_path) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_manifest_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let staging_dir = match str_from_c_ptr(staging_dir_utf8_path) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_manifest_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let policy_raw = match slice_from_ffi(unpack_policy_jcs) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_manifest_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let policy: AfmigUnpackPolicy = if policy_raw.is_empty() {
            AfmigUnpackPolicy::default()
        } else {
            match serde_json::from_slice(policy_raw) {
                Ok(p) => p,
                Err(_) => {
                    write_out_buffer(
                        out_manifest_jcs,
                        AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                    );
                    return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                }
            }
        };
        if !policy.require_manifest {
            let code = aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING;
            let err_obj = serde_json::json!({
                "error": "require_manifest=false is forbidden: .afmig containers unconditionally require manifest.json with verified digests",
                "status_code": code,
            });
            write_jcs_out(out_manifest_jcs, &err_obj, code);
            return code;
        }

        match unpack_afmig_file_to_staging_dir(
            Path::new(container_path),
            Path::new(staging_dir),
            &policy,
        ) {
            Ok(report) => {
                write_jcs_out(out_manifest_jcs, &report, AIFINA_RS_OK);
                AIFINA_RS_OK
            }
            Err(err) => {
                let code = err.ffi_status_code();
                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                write_jcs_out(out_manifest_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_manifest_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

/// C11 FFI entrypoint for vectorized Arrow 54.2 / 3-Gate 1C OLAP queries (`0x0501`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_query_arrow_olap(
    olap_plan_jcs: AifinaRsSlice,
    arrow_ipc_or_parquet_refs: AifinaRsSlice,
    out_result_jcs: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_result_jcs.is_null() {
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let plan = match slice_from_ffi(olap_plan_jcs) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_result_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let data = match slice_from_ffi(arrow_ipc_or_parquet_refs) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_result_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        match execute_olap_query(plan, data) {
            Ok(exec) => {
                let envelope = serde_json::json!({
                    "output_arrow_ipc_hex": hex::encode(&exec.output_arrow_ipc),
                    "result_jcs": exec.result_jcs,
                    "row_count": exec.row_count,
                });
                write_jcs_out(out_result_jcs, &envelope, AIFINA_RS_OK);
                AIFINA_RS_OK
            }
            Err(err) => {
                let code = err.ffi_status_code();
                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                write_jcs_out(out_result_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_result_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

#[derive(Debug, Clone, Deserialize)]
struct UnaryMchdRequest {
    mchd_detached_sig_der_hex: String,
    trusted_roots_der_hex: Vec<String>,
    #[serde(default)]
    intermediates_der_hex: Vec<String>,
    signer_inn_fl: String,
    signer_snils: String,
    t_precheck_utc_iso: String,
    t_tsp_utc_iso: String,
    required_authority_code: String,
    #[serde(default)]
    deal_amount_minor_i64: Option<i64>,
    cprr_evidence: CprrStatusEvidence,
    #[serde(default)]
    delegation_chain: Vec<MchdDelegationLinkHex>,
}

#[derive(Debug, Clone, Deserialize)]
struct UnaryUnpack1cRequest {
    format: String,
    #[serde(default = "default_max_expansion_ratio")]
    max_expansion_ratio: u64,
}

const fn default_max_expansion_ratio() -> u64 {
    50
}

#[derive(Debug, Clone, Deserialize)]
struct UnaryRenderTypstRequest {
    template_bundle: serde_json::Value,
    #[serde(default)]
    inputs_jcs: String,
    #[serde(default = "default_pdfa_profile")]
    pdfa_profile: u8,
}

const fn default_pdfa_profile() -> u8 {
    2
}

#[derive(Debug, Clone, Deserialize)]
struct UnaryWasmRequest {
    entrypoint_name: String,
    #[serde(default)]
    input_jcs: String,
    #[serde(default)]
    max_fuel: u64,
    #[serde(default)]
    max_memory_mib: u32,
    #[serde(default)]
    timeout_ms: u32,
}

#[derive(Debug, Clone, Deserialize)]
struct UnaryWasmKillSwitchRequest {
    action: String,
}

#[derive(Debug, Clone, Deserialize)]
struct UnaryStorageSafetyRequest {
    database_path: String,
    #[serde(default = "default_true")]
    acquire_exclusive_lock: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
struct UnaryCadesRequest {
    content_bytes_hex: String,
    tsp_ocsp_bundle: TspOcspEvidenceBundle,
    #[serde(default = "default_cades_profile")]
    target_profile: u8,
}

const fn default_cades_profile() -> u8 {
    1
}

fn xml_local_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    s.rsplit(':').next().unwrap_or(&s).to_owned()
}

fn assemble_xml_text_segments(segments: &[(bool, String)]) -> String {
    if segments.is_empty() {
        return String::new();
    }
    let mut start = 0usize;
    while start < segments.len() && !segments[start].0 && segments[start].1.trim().is_empty() {
        start += 1;
    }
    let mut end = segments.len();
    while end > start && !segments[end - 1].0 && segments[end - 1].1.trim().is_empty() {
        end -= 1;
    }
    if start >= end {
        return String::new();
    }
    let slice_len = end - start;
    let mut out = String::new();
    for (idx, (is_cdata, text)) in segments[start..end].iter().enumerate() {
        if *is_cdata {
            out.push_str(text);
        } else {
            let mut s = text.as_str();
            if idx == 0 {
                s = s.trim_start();
            }
            if idx + 1 == slice_len {
                s = s.trim_end();
            }
            out.push_str(s);
        }
    }
    out
}

/// Extracts top-level `<Body>` objects from a validated `EnterpriseData` 1.5..1.20 XML payload
/// into a canonical JSON array of normalized record objects (zero floats, preserving `Text` and `CData`).
fn extract_enterprise_data_records(
    xml_bytes: &[u8],
    format_version: &str,
) -> Result<Vec<serde_json::Value>, (i32, String)> {
    let decoded =
        decode_xml_1c_lenient(xml_bytes).map_err(|e| (e.ffi_status_code(), e.to_string()))?;
    let mut reader = QuickXmlReader::from_str(&decoded.decoded_utf8);
    reader.config_mut().trim_text(false);

    let mut records = Vec::new();
    let mut in_body = false;
    let mut body_depth = 0usize;

    // Active object stack inside `<Body>`: (tag_name, attributes, child_map, text/CDATA segments)
    struct XmlNode {
        tag: String,
        attrs: serde_json::Map<String, serde_json::Value>,
        fields: serde_json::Map<String, serde_json::Value>,
        text_segments: Vec<(bool, String)>,
    }

    fn insert_child_field(
        parent: &mut serde_json::Map<String, serde_json::Value>,
        key: String,
        val: serde_json::Value,
    ) {
        if let Some(existing) = parent.get_mut(&key) {
            if let serde_json::Value::Array(arr) = existing {
                arr.push(val);
            } else {
                let prev = std::mem::replace(existing, serde_json::Value::Null);
                *existing = serde_json::Value::Array(vec![prev, val]);
            }
        } else {
            parent.insert(key, val);
        }
    }

    let mut stack: Vec<XmlNode> = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(QuickXmlEvent::DocType(_)) => {
                return Err((
                    aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                    "DOCTYPE/XXE declaration is forbidden in EnterpriseData XML".to_owned(),
                ));
            }
            Ok(QuickXmlEvent::Start(e)) => {
                let name = xml_local_name(e.name().as_ref());
                if !in_body {
                    if name == "Body" {
                        in_body = true;
                        body_depth = 0;
                    }
                } else {
                    body_depth += 1;
                    let mut attrs = serde_json::Map::new();
                    for attr_res in e.attributes() {
                        let attr = attr_res.map_err(|err| {
                            (
                                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                                format!("EnterpriseData XML attribute error: {err}"),
                            )
                        })?;
                        let k = xml_local_name(attr.key.as_ref());
                        let v = attr.unescape_value().map_err(|err| {
                            (
                                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                                format!("EnterpriseData XML attribute unescape error: {err}"),
                            )
                        })?;
                        attrs.insert(k, serde_json::Value::String(v.into_owned()));
                    }
                    stack.push(XmlNode {
                        tag: name,
                        attrs,
                        fields: serde_json::Map::new(),
                        text_segments: Vec::new(),
                    });
                }
            }
            Ok(QuickXmlEvent::Empty(e)) => {
                if in_body {
                    let name = xml_local_name(e.name().as_ref());
                    let mut attrs = serde_json::Map::new();
                    for attr_res in e.attributes() {
                        let attr = attr_res.map_err(|err| {
                            (
                                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                                format!("EnterpriseData XML attribute error: {err}"),
                            )
                        })?;
                        let k = xml_local_name(attr.key.as_ref());
                        let v = attr.unescape_value().map_err(|err| {
                            (
                                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                                format!("EnterpriseData XML attribute unescape error: {err}"),
                            )
                        })?;
                        attrs.insert(k, serde_json::Value::String(v.into_owned()));
                    }
                    if body_depth == 0 {
                        records.push(serde_json::json!({
                            "attributes": attrs,
                            "fields": {},
                            "format_version": format_version,
                            "object_type": name,
                            "record_type": "enterprise_data_object",
                        }));
                    } else if let Some(parent) = stack.last_mut() {
                        let val = if attrs.is_empty() {
                            serde_json::Value::String(String::new())
                        } else {
                            serde_json::Value::Object(attrs)
                        };
                        insert_child_field(&mut parent.fields, name, val);
                    }
                }
            }
            Ok(QuickXmlEvent::Text(e)) => {
                if in_body && let Some(top) = stack.last_mut() {
                    let t = e.unescape().map_err(|err| {
                        (
                            aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                            format!("EnterpriseData XML text entity unescape error: {err}"),
                        )
                    })?;
                    if !t.is_empty() {
                        top.text_segments.push((false, t.into_owned()));
                    }
                }
            }
            Ok(QuickXmlEvent::CData(e)) => {
                if in_body && let Some(top) = stack.last_mut() {
                    let cdata = std::str::from_utf8(e.as_ref()).map_err(|err| {
                        (
                            aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                            format!("EnterpriseData XML CDATA UTF-8 decode error: {err}"),
                        )
                    })?;
                    top.text_segments.push((true, cdata.to_owned()));
                }
            }
            Ok(QuickXmlEvent::End(e)) => {
                let name = xml_local_name(e.name().as_ref());
                if in_body {
                    if body_depth == 0 && name == "Body" {
                        in_body = false;
                    } else if let Some(mut node) = stack.pop() {
                        body_depth = body_depth.saturating_sub(1);
                        let final_text = assemble_xml_text_segments(&node.text_segments);
                        if body_depth == 0 {
                            if !final_text.is_empty() {
                                node.fields.insert(
                                    "_text".to_owned(),
                                    serde_json::Value::String(final_text),
                                );
                            }
                            records.push(serde_json::json!({
                                "attributes": node.attrs,
                                "fields": node.fields,
                                "format_version": format_version,
                                "object_type": node.tag,
                                "record_type": "enterprise_data_object",
                            }));
                        } else if let Some(parent) = stack.last_mut() {
                            let val = if node.fields.is_empty() && node.attrs.is_empty() {
                                serde_json::Value::String(final_text)
                            } else {
                                let mut obj = node.fields;
                                if !node.attrs.is_empty() {
                                    obj.insert(
                                        "_attributes".to_owned(),
                                        serde_json::Value::Object(node.attrs),
                                    );
                                }
                                if !final_text.is_empty() {
                                    obj.insert(
                                        "_text".to_owned(),
                                        serde_json::Value::String(final_text),
                                    );
                                }
                                serde_json::Value::Object(obj)
                            };
                            insert_child_field(&mut parent.fields, node.tag, val);
                        }
                    }
                }
            }
            Ok(QuickXmlEvent::Eof) => break,
            Err(err) => {
                return Err((
                    aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                    format!("EnterpriseData XML record extraction error: {err}"),
                ));
            }
            _ => {}
        }
        buf.clear();
    }
    Ok(records)
}

/// Unpacks any supported 1C container format into a canonical JSON ARRAY of normalized records
/// with `record_count == records.len()` (M11).
fn execute_unpack_1c_normalized(
    format: &str,
    max_expansion_ratio: u64,
    blob: &[u8],
) -> Result<(String, Vec<serde_json::Value>), (i32, String)> {
    match format {
        "afmig" => {
            let policy = AfmigUnpackPolicy {
                max_compression_ratio: max_expansion_ratio.clamp(1, 50),
                ..AfmigUnpackPolicy::default()
            };
            // Step 1: Strictly verify manifest.json, SHA-256/BLAKE3 digests, and anti-Zip-bomb limits.
            let report = unpack_afmig_bytes(blob, &policy)
                .map_err(|e| (e.ffi_status_code(), e.to_string()))?;
            let max_total = policy.to_clamped_zip_policy().max_unpacked_bytes;

            // Step 2: Extract actual normalized records from each verified payload entry.
            let mut archive = zip::ZipArchive::new(Cursor::new(blob)).map_err(|e| {
                (
                    aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                    format!("failed to reopen verified .afmig archive: {e}"),
                )
            })?;
            let mut records = Vec::new();
            let mut total_read = 0u64;
            for chunk in &report.chunks {
                let mut entry = archive.by_name(&chunk.path).map_err(|e| {
                    (
                        aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                        format!("verified .afmig entry '{}' missing: {e}", chunk.path),
                    )
                })?;
                let mut content = Vec::new();
                let limit = max_total.saturating_sub(total_read).saturating_add(1);
                entry
                    .by_ref()
                    .take(limit)
                    .read_to_end(&mut content)
                    .map_err(|e| {
                        (
                            aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                            format!("failed reading .afmig entry '{}': {e}", chunk.path),
                        )
                    })?;
                total_read = total_read.saturating_add(content.len() as u64);
                if total_read > max_total {
                    return Err((
                        aifina_xml_xsd::AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL,
                        "unpacked .afmig records exceeded hard byte ceiling".to_owned(),
                    ));
                }

                let lower = chunk.path.to_ascii_lowercase();
                if lower.ends_with(".jsonl") || lower.ends_with(".ndjson") {
                    let text = std::str::from_utf8(&content).map_err(|_| {
                        (
                            aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                            format!("non-UTF-8 JSONL entry '{}'", chunk.path),
                        )
                    })?;
                    for line in text.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let val: serde_json::Value =
                            serde_json::from_str(trimmed).map_err(|e| {
                                (
                                    aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                                    format!("invalid JSONL record in '{}': {e}", chunk.path),
                                )
                            })?;
                        records.push(serde_json::json!({
                            "record": val,
                            "record_type": "afmig_jsonl_record",
                            "source_path": chunk.path,
                        }));
                    }
                } else if lower.ends_with(".xml") {
                    let ver = chunk.enterprise_data_version.as_deref().unwrap_or("1.0");
                    let xml_recs = extract_enterprise_data_records(&content, ver)?;
                    for rec in xml_recs {
                        records.push(serde_json::json!({
                            "record": rec,
                            "record_type": "afmig_xml_record",
                            "source_path": chunk.path,
                        }));
                    }
                }
            }
            Ok(("utf-8".to_owned(), records))
        }
        "enterprise_data_xml" => {
            let summary = inspect_enterprise_data_xml(blob)
                .map_err(|e| (e.ffi_status_code(), e.to_string()))?;
            let records = extract_enterprise_data_records(blob, &summary.format_version)?;
            Ok((summary.detected_encoding, records))
        }
        "client_bank_exchange_103" => {
            let doc =
                parse_client_bank_1c(blob).map_err(|e| (e.ffi_status_code(), e.to_string()))?;
            let records: Vec<serde_json::Value> = doc
                .documents
                .into_iter()
                .map(|d| {
                    serde_json::json!({
                        "doc_type": d.doc_type,
                        "fields": d.fields,
                        "record_type": "client_bank_document",
                    })
                })
                .collect();
            Ok((doc.encoding.as_label().to_owned(), records))
        }
        "xlsx_calamine" => {
            let opts = CalamineParseOptions::default();
            let ndjson = parse_calamine_to_ndjson(blob, &opts)
                .map_err(|e| (e.ffi_status_code(), e.to_string()))?;
            let mut records = Vec::new();
            for line in ndjson.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let val: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
                    (
                        aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                        format!("invalid calamine NDJSON line: {e}"),
                    )
                })?;
                records.push(val);
            }
            Ok(("utf-8".to_owned(), records))
        }
        other => Err((
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            format!("unsupported unpack1c format '{other}'"),
        )),
    }
}

/// Unified unary C11 FFI dispatcher (`aifina_rs_ffi.h` §7, `AifinaRsOpCode`) multiplexing all 10
/// canonical operations (`0x0101..0x0501`) plus diagnostic fault-injection (`0xFFFF`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_call_unary(
    op_code: u16,
    req_jcs: AifinaRsSlice,
    req_blob: AifinaRsSlice,
    out_resp_jcs: *mut AifinaRsBuffer,
    out_resp_blob: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out_resp_jcs.is_null() {
            write_out_buffer(out_resp_blob, AifinaRsBuffer::empty(AIFINA_RS_ERR_NULL_PTR));
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let requires_blob_out = matches!(op_code, 0x0101 | 0x0102 | 0x0301 | 0x0501);
        if requires_blob_out && out_resp_blob.is_null() {
            write_out_buffer(out_resp_jcs, AifinaRsBuffer::empty(AIFINA_RS_ERR_NULL_PTR));
            return AIFINA_RS_ERR_NULL_PTR;
        }
        let jcs_bytes = match slice_from_ffi(req_jcs) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_resp_jcs, AifinaRsBuffer::empty(code));
                write_out_buffer(out_resp_blob, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        let blob = match slice_from_ffi(req_blob) {
            Ok(s) => s,
            Err(code) => {
                write_out_buffer(out_resp_jcs, AifinaRsBuffer::empty(code));
                write_out_buffer(out_resp_blob, AifinaRsBuffer::empty(code));
                return code;
            }
        };
        write_out_buffer(out_resp_blob, AifinaRsBuffer::empty(AIFINA_RS_OK));

        match op_code {
            // Diagnostic --release fault-injection panic test (`catch_unwind -> 255`).
            AIFINA_OP_DIAG_FAULT_INJECT_PANIC => {
                resume_unwind(Box::new("aifina_ffi_fault_injection_panic"));
            }
            // AIFINA_OP_RENDER_TYPST_PDFA = 0x0101 (req_blob = optional embedded_xml_win1251)
            0x0101 => {
                let parsed: UnaryRenderTypstRequest = match serde_json::from_slice(jcs_bytes) {
                    Ok(v) => v,
                    Err(err) => {
                        let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": AIFINA_RS_ERR_INVALID_JCS_INPUT });
                        write_jcs_out(out_resp_jcs, &err_obj, AIFINA_RS_ERR_INVALID_JCS_INPUT);
                        return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                    }
                };
                let tpl_bytes = match serde_json::to_vec(&parsed.template_bundle) {
                    Ok(b) => b,
                    Err(_) => return AIFINA_RS_ERR_INVALID_JCS_INPUT,
                };
                match execute_render_typst_pdfa(
                    &tpl_bytes,
                    parsed.inputs_jcs.as_bytes(),
                    blob,
                    parsed.pdfa_profile,
                ) {
                    Ok((pdf_bytes, diag)) => {
                        write_jcs_out(out_resp_jcs, &diag, AIFINA_RS_OK);
                        write_out_buffer(
                            out_resp_blob,
                            AifinaRsBuffer::from_vec(pdf_bytes, AIFINA_RS_OK),
                        );
                        AIFINA_RS_OK
                    }
                    Err((code, msg)) => {
                        let err_obj = serde_json::json!({ "error": msg, "status_code": code });
                        write_jcs_out(out_resp_jcs, &err_obj, code);
                        code
                    }
                }
            }
            // AIFINA_OP_STREAM_ZIP64_XLSX = 0x0102 (unary helper: req_jcs = WorkbookSpec, req_blob = NDJSON rows)
            0x0102 => match InnerXlsxWriter::begin(jcs_bytes, None) {
                Ok((mut writer, mut acc)) => {
                    if !blob.is_empty() {
                        match writer.push_batch(blob) {
                            Ok(mut chunk) => acc.append(&mut chunk),
                            Err(err) => {
                                let code = err.ffi_status_code();
                                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                                write_jcs_out(out_resp_jcs, &err_obj, code);
                                return code;
                            }
                        }
                    }
                    match writer.finish() {
                        Ok((mut tail, stats)) => {
                            acc.append(&mut tail);
                            write_jcs_out(out_resp_jcs, &stats, AIFINA_RS_OK);
                            write_out_buffer(
                                out_resp_blob,
                                AifinaRsBuffer::from_vec(acc, AIFINA_RS_OK),
                            );
                            AIFINA_RS_OK
                        }
                        Err(err) => {
                            let code = err.ffi_status_code();
                            let err_obj =
                                serde_json::json!({ "error": err.to_string(), "status_code": code });
                            write_jcs_out(out_resp_jcs, &err_obj, code);
                            code
                        }
                    }
                }
                Err(err) => {
                    let code = err.ffi_status_code();
                    let err_obj =
                        serde_json::json!({ "error": err.to_string(), "status_code": code });
                    write_jcs_out(out_resp_jcs, &err_obj, code);
                    code
                }
            },
            // AIFINA_OP_PARSE_CALAMINE_SHEET = 0x0103 (req_blob = xlsx bytes)
            0x0103 => {
                let opts: CalamineParseOptions = if jcs_bytes.is_empty() {
                    CalamineParseOptions::default()
                } else {
                    match serde_json::from_slice(jcs_bytes) {
                        Ok(o) => o,
                        Err(_) => {
                            write_out_buffer(
                                out_resp_jcs,
                                AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                            );
                            return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                        }
                    }
                };
                match parse_calamine_to_ndjson(blob, &opts) {
                    Ok(ndjson) => {
                        write_out_buffer(
                            out_resp_jcs,
                            AifinaRsBuffer::from_vec(ndjson.into_bytes(), AIFINA_RS_OK),
                        );
                        AIFINA_RS_OK
                    }
                    Err(err) => {
                        let code = err.ffi_status_code();
                        let err_obj =
                            serde_json::json!({ "error": err.to_string(), "status_code": code });
                        write_jcs_out(out_resp_jcs, &err_obj, code);
                        code
                    }
                }
            }
            // AIFINA_OP_VALIDATE_XML_XSD = 0x0201 (req_jcs = catalog pack / validation envelope, req_blob = xml bytes)
            0x0201 => match execute_validate_xml_xsd(blob, jcs_bytes) {
                Ok((report, code)) => {
                    write_jcs_out(out_resp_jcs, &report, code);
                    code
                }
                Err((code, msg)) => {
                    let err_obj = serde_json::json!({ "error": msg, "status_code": code });
                    write_jcs_out(out_resp_jcs, &err_obj, code);
                    code
                }
            },
            // AIFINA_OP_UNPACK_1C_CONTAINER = 0x0202 (in-memory container unpack -> normalized JSON array of records)
            0x0202 => {
                let parsed: UnaryUnpack1cRequest = match serde_json::from_slice(jcs_bytes) {
                    Ok(v) => v,
                    Err(_) => {
                        write_out_buffer(
                            out_resp_jcs,
                            AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                        );
                        return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                    }
                };
                match execute_unpack_1c_normalized(
                    parsed.format.as_str(),
                    parsed.max_expansion_ratio,
                    blob,
                ) {
                    Ok((detected_encoding, records)) => {
                        let records_jcs = serde_jcs::to_string(&records).unwrap_or_else(|_| "[]".to_owned());
                        let out = serde_json::json!({
                            "detected_encoding": detected_encoding,
                            "record_count": records.len(),
                            "records_jcs": records_jcs,
                        });
                        write_jcs_out(out_resp_jcs, &out, AIFINA_RS_OK);
                        AIFINA_RS_OK
                    }
                    Err((code, msg)) => {
                        let err_obj = serde_json::json!({ "error": msg, "status_code": code });
                        write_jcs_out(out_resp_jcs, &err_obj, code);
                        code
                    }
                }
            }
            // AIFINA_OP_ENHANCE_CADES_X_LONG = 0x0301 (req_blob = detached CAdES-BES DER)
            0x0301 => {
                let parsed: UnaryCadesRequest = match serde_json::from_slice(jcs_bytes) {
                    Ok(v) => v,
                    Err(err) => {
                        let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": AIFINA_RS_ERR_INVALID_JCS_INPUT });
                        write_jcs_out(out_resp_jcs, &err_obj, AIFINA_RS_ERR_INVALID_JCS_INPUT);
                        return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                    }
                };
                let Ok(content) = hex::decode(&parsed.content_bytes_hex) else {
                    return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                };
                let profile = match CadesTargetProfile::from_u8(parsed.target_profile) {
                    Ok(p) => p,
                    Err(err) => return err.ffi_status_code(),
                };
                match enhance_cades(&content, blob, &parsed.tsp_ocsp_bundle, profile) {
                    Ok(res) => {
                        write_jcs_out(out_resp_jcs, &res.audit, AIFINA_RS_OK);
                        write_out_buffer(
                            out_resp_blob,
                            AifinaRsBuffer::from_vec(res.enhanced_cades_der, AIFINA_RS_OK),
                        );
                        AIFINA_RS_OK
                    }
                    Err(err) => {
                        let code = err.ffi_status_code();
                        let err_obj =
                            serde_json::json!({ "error": err.to_string(), "status_code": code });
                        write_jcs_out(out_resp_jcs, &err_obj, code);
                        code
                    }
                }
            }
            // AIFINA_OP_VALIDATE_MCHD_003 = 0x0302 (req_blob = raw EMCHD_1 XML bytes)
            0x0302 => {
                let parsed: UnaryMchdRequest = match serde_json::from_slice(jcs_bytes) {
                    Ok(v) => v,
                    Err(_) => {
                        write_out_buffer(
                            out_resp_jcs,
                            AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                        );
                        return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                    }
                };
                let Ok(sig) = hex::decode(&parsed.mchd_detached_sig_der_hex) else {
                    return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                };
                let Ok(trusted_roots_der) = parsed
                    .trusted_roots_der_hex
                    .iter()
                    .map(hex::decode)
                    .collect::<Result<Vec<_>, _>>()
                else {
                    return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                };
                let Ok(intermediates_der) = parsed
                    .intermediates_der_hex
                    .iter()
                    .map(hex::decode)
                    .collect::<Result<Vec<_>, _>>()
                else {
                    return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                };
                let mut delegation_chain = Vec::with_capacity(parsed.delegation_chain.len());
                for link in &parsed.delegation_chain {
                    let Ok(xml_bytes) = hex::decode(&link.xml_bytes_hex) else {
                        return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                    };
                    let Ok(detached_sig_der) = hex::decode(&link.detached_sig_der_hex) else {
                        return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                    };
                    delegation_chain.push(MchdDelegationLink {
                        xml_bytes,
                        detached_sig_der,
                        notarized: link.notarized,
                        cprr_evidence: link.cprr_evidence.clone(),
                    });
                }

                let req = MchdValidationRequest {
                    mchd_xml_bytes: blob.to_vec(),
                    mchd_detached_sig_der: sig,
                    trusted_roots_der,
                    intermediates_der,
                    signer_inn_fl: parsed.signer_inn_fl,
                    signer_snils: parsed.signer_snils,
                    t_precheck_utc_iso: parsed.t_precheck_utc_iso,
                    t_tsp_utc_iso: parsed.t_tsp_utc_iso,
                    required_authority_code: parsed.required_authority_code,
                    deal_amount_minor_i64: parsed.deal_amount_minor_i64,
                    cprr_evidence: parsed.cprr_evidence,
                    delegation_chain,
                };
                match validate_mchd_003(&req) {
                    Ok(verdict) => {
                        let code = if verdict.verdict == MchdVerdictKind::Valid {
                            AIFINA_RS_OK
                        } else {
                            AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED
                        };
                        write_jcs_out(out_resp_jcs, &verdict, code);
                        code
                    }
                    Err(err) => {
                        let code = err.ffi_status_code();
                        let err_obj =
                            serde_json::json!({ "error": err.to_string(), "status_code": code });
                        write_jcs_out(out_resp_jcs, &err_obj, code);
                        code
                    }
                }
            }
            // AIFINA_OP_STORAGE_SAFETY_CHECK = 0x0303
            0x0303 => {
                let parsed: UnaryStorageSafetyRequest = match serde_json::from_slice(jcs_bytes) {
                    Ok(v) => v,
                    Err(_) => {
                        write_out_buffer(
                            out_resp_jcs,
                            AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                        );
                        return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                    }
                };
                match storage_safety_gate::check_storage_safety(
                    Path::new(&parsed.database_path),
                    parsed.acquire_exclusive_lock,
                ) {
                    Ok(report) => {
                        write_jcs_out(out_resp_jcs, &report, AIFINA_RS_OK);
                        AIFINA_RS_OK
                    }
                    Err(err) => {
                        let code = err.ffi_status_code();
                        let diag = storage_safety_gate::StorageSafetyReport {
                            safe: false,
                            status_code: code,
                            canonical_db_path: parsed.database_path,
                            lock_path: None,
                            exclusive_lock_acquired: false,
                            detected_fs: "blocked".to_owned(),
                            reason: Some(err.to_string()),
                        };
                        write_jcs_out(out_resp_jcs, &diag, code);
                        code
                    }
                }
            }
            // AIFINA_OP_WASM_EVAL_HOOK = 0x0401 (req_blob = wasm bytes)
            0x0401 => {
                let parsed: UnaryWasmRequest = match serde_json::from_slice(jcs_bytes) {
                    Ok(v) => v,
                    Err(_) => {
                        write_out_buffer(
                            out_resp_jcs,
                            AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                        );
                        return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                    }
                };
                match run_wasm_hook(
                    blob,
                    &parsed.entrypoint_name,
                    parsed.input_jcs.as_bytes(),
                    parsed.max_fuel,
                    parsed.max_memory_mib,
                    parsed.timeout_ms,
                ) {
                    Ok(res) => {
                        write_jcs_out(out_resp_jcs, &res, AIFINA_RS_OK);
                        AIFINA_RS_OK
                    }
                    Err(err) => {
                        let code = err.ffi_status_code();
                        let err_obj = serde_json::json!({
                            "error": err.to_string(),
                            "status_code": code,
                            "timeout_outcome": err.timeout_outcome(),
                        });
                        write_jcs_out(out_resp_jcs, &err_obj, code);
                        code
                    }
                }
            }
            // AIFINA_OP_WASM_KILL_SWITCH = 0x0402 (`{"action":"trigger"|"reset"|"status"}`, M3)
            AIFINA_OP_WASM_KILL_SWITCH => {
                let parsed: UnaryWasmKillSwitchRequest = match serde_json::from_slice(jcs_bytes) {
                    Ok(v) => v,
                    Err(err) => {
                        let err_obj = serde_json::json!({
                            "error": err.to_string(),
                            "status_code": AIFINA_RS_ERR_INVALID_JCS_INPUT,
                        });
                        write_jcs_out(out_resp_jcs, &err_obj, AIFINA_RS_ERR_INVALID_JCS_INPUT);
                        return AIFINA_RS_ERR_INVALID_JCS_INPUT;
                    }
                };
                match parsed.action.as_str() {
                    "trigger" => {
                        global_kill_switch().trigger();
                        let out = serde_json::json!({ "triggered": true });
                        write_jcs_out(out_resp_jcs, &out, AIFINA_RS_OK);
                        AIFINA_RS_OK
                    }
                    "reset" => {
                        global_kill_switch().reset();
                        let out = serde_json::json!({ "triggered": false });
                        write_jcs_out(out_resp_jcs, &out, AIFINA_RS_OK);
                        AIFINA_RS_OK
                    }
                    "status" => {
                        let triggered = global_kill_switch().is_triggered();
                        let out = serde_json::json!({ "triggered": triggered });
                        write_jcs_out(out_resp_jcs, &out, AIFINA_RS_OK);
                        AIFINA_RS_OK
                    }
                    other => {
                        let err_obj = serde_json::json!({
                            "error": format!(
                                "unsupported kill-switch action '{other}'; expected 'trigger', 'reset', or 'status'"
                            ),
                            "status_code": AIFINA_RS_ERR_INVALID_JCS_INPUT,
                        });
                        write_jcs_out(out_resp_jcs, &err_obj, AIFINA_RS_ERR_INVALID_JCS_INPUT);
                        AIFINA_RS_ERR_INVALID_JCS_INPUT
                    }
                }
            }
            // AIFINA_OP_QUERY_ARROW_OLAP = 0x0501 (req_blob = Arrow IPC stream)
            0x0501 => match execute_olap_query(jcs_bytes, blob) {
                Ok(exec) => {
                    let meta = serde_json::json!({
                        "result_jcs": exec.result_jcs,
                        "row_count": exec.row_count,
                    });
                    write_jcs_out(out_resp_jcs, &meta, AIFINA_RS_OK);
                    write_out_buffer(
                        out_resp_blob,
                        AifinaRsBuffer::from_vec(exec.output_arrow_ipc, AIFINA_RS_OK),
                    );
                    AIFINA_RS_OK
                }
                Err(err) => {
                    let code = err.ffi_status_code();
                    let err_obj =
                        serde_json::json!({ "error": err.to_string(), "status_code": code });
                    write_jcs_out(out_resp_jcs, &err_obj, code);
                    code
                }
            },
            _ => {
                write_out_buffer(
                    out_resp_jcs,
                    AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                );
                AIFINA_RS_ERR_INVALID_JCS_INPUT
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_out_buffer(
            out_resp_jcs,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        write_out_buffer(
            out_resp_blob,
            AifinaRsBuffer::empty(AIFINA_RS_ERR_PANIC_CAUGHT),
        );
        AIFINA_RS_ERR_PANIC_CAUGHT
    })
}

#[cfg(test)]
mod ffi_contract_tests {
    use super::*;
    use std::io::Write;

    fn slice_of(b: &[u8]) -> AifinaRsSlice {
        AifinaRsSlice {
            ptr: if b.is_empty() {
                ptr::null()
            } else {
                b.as_ptr()
            },
            len: b.len(),
        }
    }

    #[allow(unsafe_code)]
    fn buf_to_vec_and_free(buf: AifinaRsBuffer) -> Vec<u8> {
        let out = if buf.ptr.is_null() || buf.len == 0 {
            Vec::new()
        } else {
            // SAFETY: `buf` was returned by an `aifina_rs_*` call with valid `(ptr, len)`.
            unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) }.to_vec()
        };
        aifina_rs_free_buffer(buf);
        out
    }

    #[test]
    fn null_mandatory_out_pointers_return_status_1_without_losing_xlsx_chunks() {
        // 1. Open a real XLSX writer session.
        let spec =
            br#"{"headers":["Account","Debit"],"sheet_name":"OSV","with_subtotal_row":true}"#;
        let mut writer: *mut AifinaRsXlsxWriter = ptr::null_mut();
        let mut diag = AifinaRsBuffer::empty(0);
        let rc_begin = aifina_rs_xlsx_begin(slice_of(spec), ptr::null(), &mut writer, &mut diag);
        assert_eq!(rc_begin, AIFINA_RS_OK);
        assert!(!writer.is_null());
        aifina_rs_free_buffer(diag);

        // 2. M14 Negative: `aifina_rs_xlsx_push_batch` with NULL `out_zip_chunk` MUST return 1
        //    and MUST NOT advance/lose the writer chunk!
        let row =
            br#"{"cells":[{"type":"text","value":"51"},{"type":"money_minor","minor":10000}]}"#;
        let rc_null_push = aifina_rs_xlsx_push_batch(writer, slice_of(row), ptr::null_mut());
        assert_eq!(rc_null_push, AIFINA_RS_ERR_NULL_PTR);

        // 3. M14 Negative: `aifina_rs_xlsx_finish` with NULL `out_final_zip_chunk` MUST return 1
        //    and MUST NOT consume/free `writer`!
        let rc_null_finish = aifina_rs_xlsx_finish(writer, ptr::null_mut(), ptr::null_mut());
        assert_eq!(rc_null_finish, AIFINA_RS_ERR_NULL_PTR);

        // 4. Positive recovery: retry valid `push_batch` and `finish` on the intact writer -> valid ZIP64!
        let mut chunk1 = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_xlsx_push_batch(writer, slice_of(row), &mut chunk1),
            AIFINA_RS_OK
        );
        let mut zip_bytes = buf_to_vec_and_free(chunk1);

        let mut chunk2 = AifinaRsBuffer::empty(0);
        let mut stats = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_xlsx_finish(writer, &mut chunk2, &mut stats),
            AIFINA_RS_OK
        );
        zip_bytes.extend_from_slice(&buf_to_vec_and_free(chunk2));
        let stats_bytes = buf_to_vec_and_free(stats);
        let stats_json: serde_json::Value =
            serde_json::from_slice(&stats_bytes).unwrap_or_default();
        assert_eq!(stats_json["rows_written"], serde_json::json!(1));
        assert!(zip_bytes.starts_with(b"PK\x03\x04"));

        // 5. Other C11 entrypoints also reject NULL mandatory out-pointers with status 1.
        assert_eq!(
            aifina_rs_render_typst_pdfa(
                slice_of(b"{}"),
                slice_of(b"{}"),
                slice_of(b""),
                2,
                ptr::null_mut(),
                ptr::null_mut()
            ),
            AIFINA_RS_ERR_NULL_PTR
        );
        assert_eq!(
            aifina_rs_validate_xml_xsd(slice_of(b"<a/>"), slice_of(b""), ptr::null_mut()),
            AIFINA_RS_ERR_NULL_PTR
        );
        assert_eq!(
            aifina_rs_run_wasm_hook(
                slice_of(b""),
                c"f".as_ptr(),
                slice_of(b"{}"),
                1000,
                16,
                15,
                ptr::null_mut()
            ),
            AIFINA_RS_ERR_NULL_PTR
        );
        assert_eq!(
            aifina_rs_query_arrow_olap(slice_of(b"{}"), slice_of(b""), ptr::null_mut()),
            AIFINA_RS_ERR_NULL_PTR
        );
        assert_eq!(
            aifina_rs_call_unary(
                0x0501,
                slice_of(b"{}"),
                slice_of(b""),
                ptr::null_mut(),
                ptr::null_mut()
            ),
            AIFINA_RS_ERR_NULL_PTR
        );
    }

    #[test]
    fn xml_xsd_honors_schema_id_and_expected_encoding_and_typst_rejects_missing_template() {
        let upd_utf8 = r#"<?xml version="1.0" encoding="UTF-8"?>
<Файл ИдФайл="ON_NSCHFDOPPR_2BM-1_2BM-2_20260401_GUID" ВерсФорм="5.03">
  <Документ КНД="1115131" Функция="СЧФДОП" ДатаИнфПр="01.04.2026">
    <СвСчФакт НомерДок="42" ДатаДок="01.04.2026" КодОКВ="643">
      <СвПрод><ИдСв><СвЮЛУч ИННЮЛ="7707083893" КПП="773601001"/></ИдСв></СвПрод>
      <СвПокуп><ИдСв><СвЮЛУч ИННЮЛ="7702070139" КПП="770201001"/></ИдСв></СвПокуп>
      <СвАвСчФ НомСчФПродАв="АВ-100" ДатаСчФПродАв="15.03.2026"/>
    </СвСчФакт>
    <ТаблСчФакт>
      <СведТов НомСтр="1" НаимТов="Товар" КолТов="1.000" ЦенаТов="100.00" СтТовБезНДС="100.00" СтТовУчНал="120.00"/>
      <ВсегоОпл СтТовБезНДСВсего="100.00" СтТовУчНалВсего="120.00"/>
    </ТаблСчФакт>
  </Документ>
</Файл>"#
            .as_bytes();

        // Positive: matching schema + matching encoding
        let ok_env = br#"{"expected_encoding":"utf-8","schema_id":"ON_NSCHFDOPPR@5.03"}"#;
        let mut out = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_validate_xml_xsd(slice_of(upd_utf8), slice_of(ok_env), &mut out),
            AIFINA_RS_OK
        );
        let _ = buf_to_vec_and_free(out);

        // Negative: mismatched encoding (expected windows-1251 for UTF-8 XML) -> status 31
        let bad_enc = br#"{"expected_encoding":"windows-1251","schema_id":"ON_NSCHFDOPPR@5.03"}"#;
        let mut out = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_validate_xml_xsd(slice_of(upd_utf8), slice_of(bad_enc), &mut out),
            aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING
        );
        let _ = buf_to_vec_and_free(out);

        // Negative: wrong schema (NO_NDS@5.12 on UPD 5.03) -> status 32
        let wrong_schema = br#"{"expected_encoding":"utf-8","schema_id":"NO_NDS@5.12"}"#;
        let mut out = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_validate_xml_xsd(slice_of(upd_utf8), slice_of(wrong_schema), &mut out),
            aifina_xml_xsd::AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
        );
        let _ = buf_to_vec_and_free(out);

        // Negative: unknown schema_id -> status 32
        let unknown_schema = br#"{"schema_id":"UNKNOWN_SCHEMA@9.99"}"#;
        let mut out = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_validate_xml_xsd(slice_of(upd_utf8), slice_of(unknown_schema), &mut out),
            aifina_xml_xsd::AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
        );
        let _ = buf_to_vec_and_free(out);

        // M10 Negative: Typst render without explicit `main_typ` MUST fail closed (no synthetic stub!)
        let stub_req = br#"{"doc_id":"d1","template_id":"unknown_form_v1"}"#;
        let mut out_pdf = AifinaRsBuffer::empty(0);
        let mut out_diag = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_render_typst_pdfa(
                slice_of(stub_req),
                slice_of(b"{}"),
                slice_of(b""),
                2,
                &mut out_pdf,
                &mut out_diag
            ),
            aifina_render::AIFINA_RS_ERR_TYPST_COMPILE_FAILED
        );
        aifina_rs_free_buffer(out_pdf);
        aifina_rs_free_buffer(out_diag);
    }

    #[test]
    fn unpack_1c_returns_canonical_json_arrays_for_enterprisedata_and_afmig() {
        // 1. EnterpriseData XML -> JSON array of extracted <Body> objects!
        let ed_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Message xmlns:msg="http://www.1c.ru/SSL/Exchange/Message">
  <Header><Format>http://v8.1c.ru/edi/edi_stnd/EnterpriseData/1.16</Format></Header>
  <Body>
    <Документ.РеализацияТоваровУслуг><Номер>120</Номер><Сумма>61000.00</Сумма></Документ.РеализацияТоваровУслуг>
    <Справочник.Контрагенты><ИНН>7707083893</ИНН></Справочник.Контрагенты>
  </Body>
</Message>"#
            .as_bytes();
        let req_jcs = br#"{"format":"enterprise_data_xml","max_expansion_ratio":50}"#;
        let mut out_jcs = AifinaRsBuffer::empty(0);
        let mut out_blob = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_call_unary(
                0x0202,
                slice_of(req_jcs),
                slice_of(ed_xml),
                &mut out_jcs,
                &mut out_blob
            ),
            AIFINA_RS_OK
        );
        let env: serde_json::Value =
            serde_json::from_slice(&buf_to_vec_and_free(out_jcs)).unwrap_or_default();
        aifina_rs_free_buffer(out_blob);
        assert_eq!(env["record_count"], serde_json::json!(2));
        let records_str = env["records_jcs"].as_str().unwrap_or("");
        let records: serde_json::Value = serde_json::from_str(records_str).unwrap_or_default();
        let arr = records.as_array();
        assert!(arr.is_some_and(|a| a.len() == 2));
        assert_eq!(records[0]["fields"]["Номер"], "120");
        assert_eq!(records[1]["fields"]["ИНН"], "7707083893");

        // 2. Valid `.afmig` container -> JSON array of extracted JSONL records!
        let jsonl = b"{\"account\":\"51\",\"debit_minor\":500000}\n{\"account\":\"60.01\",\"credit_minor\":500000}\n";
        let sha_hex = hex::encode(Sha256::digest(jsonl));
        let manifest = serde_json::json!({
            "package_format": "afmig/1",
            "schema_version": "1.0.0",
            "files": [
                {
                    "archive_path": "data/01_osv.jsonl",
                    "row_count": 2,
                    "sha256": sha_hex,
                    "uncompressed_bytes": jsonl.len()
                }
            ]
        });
        let mut zip_buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut zip_buf);
            let opts = zip::write::SimpleFileOptions::default();
            let _ = zw.start_file("manifest.json", opts);
            let _ = zw.write_all(manifest.to_string().as_bytes());
            let _ = zw.start_file("data/01_osv.jsonl", opts);
            let _ = zw.write_all(jsonl);
            let _ = zw.finish();
        }
        let afmig_bytes = zip_buf.into_inner();
        let afmig_req = br#"{"format":"afmig","max_expansion_ratio":50}"#;
        let mut out_jcs = AifinaRsBuffer::empty(0);
        let mut out_blob = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_call_unary(
                0x0202,
                slice_of(afmig_req),
                slice_of(&afmig_bytes),
                &mut out_jcs,
                &mut out_blob
            ),
            AIFINA_RS_OK
        );
        let env2: serde_json::Value =
            serde_json::from_slice(&buf_to_vec_and_free(out_jcs)).unwrap_or_default();
        aifina_rs_free_buffer(out_blob);
        assert_eq!(env2["record_count"], serde_json::json!(2));
        let recs2: serde_json::Value =
            serde_json::from_str(env2["records_jcs"].as_str().unwrap_or("")).unwrap_or_default();
        assert!(recs2.as_array().is_some_and(|a| a.len() == 2));
        assert_eq!(recs2[0]["record"]["account"], "51");
        assert_eq!(recs2[1]["record"]["account"], "60.01");

        // 3. #5 (M11): EnterpriseData XML with CDATA fields & mixed Text+CDATA preserves exact values!
        let cdata_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<Message>
  <Header><Format>http://v8.1c.ru/edi/edi_stnd/EnterpriseData/1.16</Format></Header>
  <Body>
    <Document>
      <Comment><![CDATA[OOO "Alpha" & Co <2026>]]></Comment>
      <Mixed>Prefix <![CDATA[& <Middle>]]> Suffix</Mixed>
      <Spaced><![CDATA[  exact spaces  ]]></Spaced>
    </Document>
  </Body>
</Message>"#;
        let mut out_cdata_jcs = AifinaRsBuffer::empty(0);
        let mut out_cdata_blob = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_call_unary(
                0x0202,
                slice_of(req_jcs),
                slice_of(cdata_xml),
                &mut out_cdata_jcs,
                &mut out_cdata_blob
            ),
            AIFINA_RS_OK
        );
        let cdata_env: serde_json::Value =
            serde_json::from_slice(&buf_to_vec_and_free(out_cdata_jcs)).unwrap_or_default();
        aifina_rs_free_buffer(out_cdata_blob);
        assert_eq!(cdata_env["record_count"], serde_json::json!(1));
        let cdata_recs: serde_json::Value =
            serde_json::from_str(cdata_env["records_jcs"].as_str().unwrap_or(""))
                .unwrap_or_default();
        assert_eq!(
            cdata_recs[0]["fields"]["Comment"],
            "OOO \"Alpha\" & Co <2026>"
        );
        assert_eq!(cdata_recs[0]["fields"]["Mixed"], "Prefix & <Middle> Suffix");
        assert_eq!(cdata_recs[0]["fields"]["Spaced"], "  exact spaces  ");
    }

    #[test]
    fn c_abi_wasm_kill_switch_triggers_interrupts_and_resets_m3() {
        let pure_42_wasm: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x01, 0x60, 0x00, 0x01,
            0x7f, 0x03, 0x02, 0x01, 0x00, 0x07, 0x16, 0x01, 0x12, b'c', b'o', b'n', b't', b'r',
            b'i', b'b', b'u', b't', b'e', b'_', b'p', b'o', b's', b't', b'i', b'n', b'g', 0x00,
            0x00, 0x0a, 0x06, 0x01, 0x04, 0x00, 0x41, 0x2a, 0x0b,
        ];

        // Trigger global KillSwitch strictly through C ABI (`aifina_rs_call_unary(0x0402)`).
        let mut out_jcs = AifinaRsBuffer::empty(0);
        let mut out_blob = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_call_unary(
                AIFINA_OP_WASM_KILL_SWITCH,
                slice_of(br#"{"action":"trigger"}"#),
                slice_of(b""),
                &mut out_jcs,
                &mut out_blob
            ),
            AIFINA_RS_OK
        );
        let trig_json: serde_json::Value =
            serde_json::from_slice(&buf_to_vec_and_free(out_jcs)).unwrap_or_default();
        aifina_rs_free_buffer(out_blob);
        assert_eq!(trig_json["triggered"], serde_json::json!(true));

        // Executing WASM hook via C ABI MUST fail with status 52 (`INFRA_RETRYABLE`).
        let mut hook_out = AifinaRsBuffer::empty(0);
        let rc_killed = aifina_rs_run_wasm_hook(
            slice_of(pure_42_wasm),
            c"contribute_posting".as_ptr(),
            slice_of(b"{}"),
            0,
            0,
            0,
            &mut hook_out,
        );
        let hook_err_json: serde_json::Value =
            serde_json::from_slice(&buf_to_vec_and_free(hook_out)).unwrap_or_default();

        // Always reset via C ABI before asserting so other tests are unaffected.
        let mut reset_jcs = AifinaRsBuffer::empty(0);
        let mut reset_blob = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_call_unary(
                AIFINA_OP_WASM_KILL_SWITCH,
                slice_of(br#"{"action":"reset"}"#),
                slice_of(b""),
                &mut reset_jcs,
                &mut reset_blob
            ),
            AIFINA_RS_OK
        );
        let reset_json: serde_json::Value =
            serde_json::from_slice(&buf_to_vec_and_free(reset_jcs)).unwrap_or_default();
        aifina_rs_free_buffer(reset_blob);
        assert_eq!(reset_json["triggered"], serde_json::json!(false));

        assert_eq!(
            rc_killed,
            aifina_wasm_host::AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT
        );
        assert_eq!(
            hook_err_json["timeout_outcome"],
            serde_json::json!("INFRA_RETRYABLE")
        );

        // After C ABI reset, WASM hook succeeds normally.
        let mut ok_out = AifinaRsBuffer::empty(0);
        assert_eq!(
            aifina_rs_run_wasm_hook(
                slice_of(pure_42_wasm),
                c"contribute_posting".as_ptr(),
                slice_of(b"{}"),
                0,
                0,
                0,
                &mut ok_out
            ),
            AIFINA_RS_OK
        );
        let ok_bytes = buf_to_vec_and_free(ok_out);
        assert!(String::from_utf8_lossy(&ok_bytes).contains("42"));
    }
}
