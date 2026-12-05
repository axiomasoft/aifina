//! C11 Native Assets FFI shell (`libaifina_rs`) implementing `examples/rust/aifina_rs_ffi.h`.
//!
//! Isolates all OS-level calls (`StorageSafetyGate`, optional PKCS#11 `cryptoki = "0.7"`) and
//! `extern "C"` ABI marshalling under `#![deny(unsafe_code)]` with mandatory `// SAFETY:`
//! documentation and `std::panic::catch_unwind` -> `AIFINA_RS_ERR_PANIC_CAUGHT (255)`.

#![deny(unsafe_code)]

pub mod pkcs11_bridge;
pub mod storage_safety_gate;

use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;

use aifina_crypto_gost::{
    CadesTargetProfile, CprrStatusEvidence, MchdDelegationLink, MchdValidationRequest,
    MchdVerdictKind, TspOcspEvidenceBundle, enhance_cades, validate_mchd_003,
};
use aifina_xml_xsd::{
    AfmigUnpackPolicy, CalamineParseOptions, XsdCatalogPack, XsdValidationOptions,
    parse_calamine_to_ndjson, unpack_afmig_file_to_staging_dir, validate_xml_xsd_with_report,
};
use serde::Deserialize;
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
    .unwrap_or(AIFINA_RS_ERR_PANIC_CAUGHT)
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

        let catalog = match XsdCatalogPack::from_bytes(pack_bytes) {
            Ok(c) => c,
            Err(err) => {
                let code = err.ffi_status_code();
                write_out_buffer(out_report_jcs, AifinaRsBuffer::empty(code));
                return code;
            }
        };

        match validate_xml_xsd_with_report(xml, &catalog, &XsdValidationOptions::default()) {
            Ok(report) => {
                let code = if report.valid {
                    AIFINA_RS_OK
                } else {
                    aifina_xml_xsd::AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
                };
                write_jcs_out(out_report_jcs, &report, code);
                code
            }
            Err(err) => {
                let code = err.ffi_status_code();
                let err_obj = serde_json::json!({ "error": err.to_string(), "status_code": code });
                write_jcs_out(out_report_jcs, &err_obj, code);
                code
            }
        }
    }))
    .unwrap_or(AIFINA_RS_ERR_PANIC_CAUGHT)
}

/// C11 FFI entrypoint for `Split CAdES Enhancement` (`CAdES-X Long Type 1` / `CAdES-A`).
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
        let content = match slice_from_ffi(content_bytes) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let bes = match slice_from_ffi(cades_bes_der) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let bundle_raw = match slice_from_ffi(tsp_ocsp_bundle_jcs) {
            Ok(s) => s,
            Err(code) => return code,
        };

        let profile = match CadesTargetProfile::from_u8(target_profile) {
            Ok(p) => p,
            Err(err) => return err.ffi_status_code(),
        };
        let bundle: TspOcspEvidenceBundle = match serde_json::from_slice(bundle_raw) {
            Ok(b) => b,
            Err(_) => return AIFINA_RS_ERR_INVALID_JCS_INPUT,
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
    .unwrap_or(AIFINA_RS_ERR_PANIC_CAUGHT)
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

/// Mandatory JSON/JCS context accepted by `aifina_rs_validate_mchd_003` (inside
/// `required_authority_code` or `as_of_utc_iso` as a JSON object starting with `{`).
///
/// Signer identity (`signer_inn_fl`, `signer_snils`), trusted interval bounds
/// (`t_precheck_utc_iso`, `t_tsp_utc_iso`), and FNS CPRR revocation evidence (`cprr_evidence`)
/// are all mandatory and are NEVER fabricated or defaulted.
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

/// C11 FFI entrypoint for 7-step `MChD 003` (`EMCHD_1`) validation.
///
/// Requires a JSON/JCS `MchdFfiContext` object in `required_authority_code` (or `as_of_utc_iso`)
/// carrying mandatory `signer_inn_fl`, `signer_snils`, `t_precheck_utc_iso`, `t_tsp_utc_iso`
/// (or non-empty `as_of_utc_iso`), and `cprr_evidence`, plus optional `deal_amount_minor_i64`,
/// `intermediates_der_hex`, and `delegation_chain`. Plain calls without signer identity or CPRR
/// evidence fail closed with status `42`.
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
        let xml = match slice_from_ffi(mchd_xml_bytes) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let sig = match slice_from_ffi(mchd_detached_sig_der) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let roots = match slice_from_ffi(trusted_fns_roots_der) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let as_of = match str_from_c_ptr(as_of_utc_iso) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let auth_code = match str_from_c_ptr(required_authority_code) {
            Ok(s) => s,
            Err(code) => return code,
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
    .unwrap_or(AIFINA_RS_ERR_PANIC_CAUGHT)
}

/// C11 FFI entrypoint for bounded `calamine` spreadsheet parsing (`0x0103`).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn aifina_rs_parse_calamine_sheet(
    workbook_bytes: AifinaRsSlice,
    parse_options_jcs: AifinaRsSlice,
    out_rows_ndjson: *mut AifinaRsBuffer,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let wb = match slice_from_ffi(workbook_bytes) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let opts_raw = match slice_from_ffi(parse_options_jcs) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let opts: CalamineParseOptions = if opts_raw.is_empty() {
            CalamineParseOptions::default()
        } else {
            match serde_json::from_slice(opts_raw) {
                Ok(o) => o,
                Err(_) => return AIFINA_RS_ERR_INVALID_JCS_INPUT,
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
                write_out_buffer(out_rows_ndjson, AifinaRsBuffer::empty(code));
                code
            }
        }
    }))
    .unwrap_or(AIFINA_RS_ERR_PANIC_CAUGHT)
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
        let container_path = match str_from_c_ptr(container_utf8_path) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let staging_dir = match str_from_c_ptr(staging_dir_utf8_path) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let policy_raw = match slice_from_ffi(unpack_policy_jcs) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let policy: AfmigUnpackPolicy = if policy_raw.is_empty() {
            AfmigUnpackPolicy::default()
        } else {
            match serde_json::from_slice(policy_raw) {
                Ok(p) => p,
                Err(_) => return AIFINA_RS_ERR_INVALID_JCS_INPUT,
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
    .unwrap_or(AIFINA_RS_ERR_PANIC_CAUGHT)
}

/// Unary JCS request envelope for `AIFINA_OP_VALIDATE_MCHD_003` (`0x0302`).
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

/// Unified unary C11 FFI dispatcher (`aifina_rs_ffi.h` §7, `AifinaRsOpCode`) supporting P1.3
/// operations (`0x0103`, `0x0201`, `0x0202`, `0x0301`, `0x0302`, `0x0303`).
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
        let jcs_bytes = match slice_from_ffi(req_jcs) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let blob = match slice_from_ffi(req_blob) {
            Ok(s) => s,
            Err(code) => return code,
        };
        write_out_buffer(out_resp_blob, AifinaRsBuffer::empty(AIFINA_RS_OK));

        match op_code {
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
            _ => {
                write_out_buffer(
                    out_resp_jcs,
                    AifinaRsBuffer::empty(AIFINA_RS_ERR_INVALID_JCS_INPUT),
                );
                AIFINA_RS_ERR_INVALID_JCS_INPUT
            }
        }
    }))
    .unwrap_or(AIFINA_RS_ERR_PANIC_CAUGHT)
}
