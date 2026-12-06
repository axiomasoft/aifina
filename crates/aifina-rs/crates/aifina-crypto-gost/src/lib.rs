//! Thin `CryptoProvider` adapter over certified SKZI (`libcades_ffi.rs <= 200 LOC` +
//! `cryptoki >= 0.12.1`) and pure-Rust RustCrypto (`cms >= 0.2.3`, `x509-cert >= 0.3.1`,
//! `der >= 0.8.3`, `streebog >= 0.11`) plus compressed 7-step MChD `003` (`<= 250 LOC`).
//!
//! Enforces `00-ARCHITECTURE-OVERRIDE.md §5`: zero hand-rolled GOST elliptic curve / CMS
//! wheels (`gost_verify.rs`, `cades_enhancer.rs`, and `gost3410` permanently removed).

pub mod libcades_ffi;
pub mod mchd_003;
pub mod pkcs11_bridge;

use aifina_core::{BusinessDate, ProblemDetails};
use aifina_ports::{
    CadesLevel, CmsMetadata, CmsSignature, CryptoProvider, HumanActorProof, SignRequest,
    VerificationReport,
};
use cms::content_info::ContentInfo;
use cms::signed_data::SignedData;
use der::Decode as _;
use der07::{Decode as CmsDecode, Encode as CmsEncode};
use streebog::{Digest, Streebog256, Streebog512};
use thiserror::Error;
use x509_cert::Certificate;

/// Dynamically loaded `libcades` + `libcapi20` symbols held for process lifetime (CPCSP-15604).
pub struct CadesSymbols {
    pub(crate) _cades_handle: usize,
    pub(crate) _capi_handle: usize,
    pub(crate) sign_hash: SignFn,
    pub(crate) verify_detached: VerifyFn,
    pub(crate) enhance_message: EnhanceFn,
    /// `CadesFreeBlob` symbol.
    pub free_blob: FreeBlobFn,
    /// `CadesFreeVerificationInfo` symbol.
    pub free_verify_info: FreeInfoFn,
    pub(crate) open_store: OpenStoreFn,
    pub(crate) find_cert: FindCertFn,
    pub(crate) free_cert: FreeCertFn,
    pub(crate) close_store: CloseStoreFn,
}

pub use libcades_ffi::{BlobGuard, CertGuard, InfoGuard};

static CADES_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, &'static CadesSymbols>>,
> = std::sync::OnceLock::new();

/// Loads `libcades` at most once per path via `OnceLock` without ever calling `dlclose` (CPCSP-15604).
pub fn load_libcades_once(lib_path: &str) -> Result<&'static CadesSymbols, String> {
    let mut cache = CADES_CACHE
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .map_err(|_| "libcades cache poisoned".to_owned())?;
    if let Some(&syms) = cache.get(lib_path) {
        return Ok(syms);
    }
    let leaked: &'static CadesSymbols =
        Box::leak(Box::new(libcades_ffi::load_libcades_inner(lib_path)?));
    cache.insert(lib_path.to_owned(), leaked);
    Ok(leaked)
}

#[cfg(unix)]
pub(crate) fn capi_candidate_paths(lib_path: &str) -> Vec<std::ffi::CString> {
    use std::path::Path;
    let names: &[&str] = if cfg!(target_os = "macos") {
        &["libcapi20.dylib"]
    } else {
        &["libcapi20.so.4", "libcapi20.so"]
    };
    let mut out = Vec::new();
    for dir in Path::new(lib_path).parent().into_iter().chain([
        Path::new("/opt/cprocsp/lib/amd64"),
        Path::new("/opt/cprocsp/lib"),
    ]) {
        for name in names {
            if let Ok(cp) = std::ffi::CString::new(dir.join(name).to_string_lossy().as_bytes()) {
                out.push(cp);
            }
        }
    }
    out
}
pub use mchd_003::{
    CprrStatus, CprrThreeFieldEvidence, MAX_DELEGATION_DEPTH, MAX_EDO_CPRR_TTL_SECONDS,
    Mchd003ValidationInput, Mchd003Verdict, MchdParentLink, validate_mchd_003,
};

/// Platform wide character (`u16` on Windows, `u32` on Unix per `cades.h` `sizeof(wchar_t)`).
#[cfg(windows)]
pub type WChar = u16;
/// Platform wide character (`u16` on Windows, `u32` on Unix per `cades.h` `sizeof(wchar_t)`).
#[cfg(not(windows))]
pub type WChar = u32;

/// CAdES-BES constant (`0x01`).
pub const CADES_BES: u32 = 0x01;
/// CAdES-T constant (`0x05`).
pub const CADES_T: u32 = 0x05;
/// CAdES-X Long Type 1 constant (`0x5d`).
pub const CADES_X_LONG_TYPE_1: u32 = 0x5d;
/// CAdES-E-A archival constant (`0xdd`).
pub const CADES_A: u32 = 0xdd;

/// Raw `CRYPT_DATA_BLOB` layout compatible with `libcades`.
#[repr(C)]
pub struct CryptDataBlob {
    /// Byte length of `pb_data`.
    pub cb_data: std::ffi::c_uint,
    /// Pointer allocated by `libcades`.
    pub pb_data: *mut u8,
}

#[repr(C)]
pub(crate) struct CryptAlgorithmIdentifier {
    pub(crate) psz_obj_id: *const std::ffi::c_char,
    pub(crate) parameters: CryptDataBlob,
}

#[repr(C)]
pub(crate) struct CryptSignMessagePara {
    pub(crate) cb_size: std::ffi::c_uint,
    pub(crate) dw_msg_encoding_type: std::ffi::c_uint,
    pub(crate) p_signing_cert: *const std::ffi::c_void,
    pub(crate) hash_algorithm: CryptAlgorithmIdentifier,
    pub(crate) pv_hash_aux_info: *const std::ffi::c_void,
    pub(crate) c_msg_cert: std::ffi::c_uint,
    pub(crate) rgp_msg_cert: *const *const std::ffi::c_void,
    pub(crate) c_msg_crl: std::ffi::c_uint,
    pub(crate) rgp_msg_crl: *const *const std::ffi::c_void,
    pub(crate) c_auth_attr: std::ffi::c_uint,
    pub(crate) rg_auth_attr: *const std::ffi::c_void,
    pub(crate) c_unauth_attr: std::ffi::c_uint,
    pub(crate) rg_unauth_attr: *const std::ffi::c_void,
    pub(crate) dw_flags: std::ffi::c_uint,
    pub(crate) dw_inner_content_type: std::ffi::c_uint,
}

#[repr(C)]
pub(crate) struct CryptVerifyMessagePara {
    pub(crate) cb_size: std::ffi::c_uint,
    pub(crate) dw_msg_and_cert_encoding_type: std::ffi::c_uint,
    pub(crate) h_crypt_prov: usize,
    pub(crate) pfn_get_signer_certificate: *const std::ffi::c_void,
    pub(crate) pv_get_arg: *const std::ffi::c_void,
}

#[repr(C)]
pub(crate) struct CadesServiceConnectionPara {
    pub(crate) dw_size: std::ffi::c_uint,
    pub(crate) wsz_uri: *const WChar,
    pub(crate) p_auth_para: *const std::ffi::c_void,
}

#[repr(C)]
pub(crate) struct CadesSignPara {
    pub(crate) dw_size: std::ffi::c_uint,
    pub(crate) dw_cades_type: std::ffi::c_uint,
    pub(crate) p_signer_cert: *const std::ffi::c_void,
    pub(crate) sz_hash_algorithm: *const std::ffi::c_char,
    pub(crate) h_additional_store: *mut std::ffi::c_void,
    pub(crate) p_tsp_connection_para: *const CadesServiceConnectionPara,
    pub(crate) p_proxy_para: *const std::ffi::c_void,
    pub(crate) p_cades_extra_para: *mut std::ffi::c_void,
    pub(crate) c_additional_ocsp: std::ffi::c_uint,
    pub(crate) rg_additional_ocsp: *const *const WChar,
}

#[repr(C)]
pub(crate) struct CadesSignMessagePara {
    pub(crate) dw_size: std::ffi::c_uint,
    pub(crate) p_sign_message_para: *const CryptSignMessagePara,
    pub(crate) p_cades_sign_para: *const CadesSignPara,
}

#[repr(C)]
pub(crate) struct CadesEnhanceMessagePara {
    pub(crate) dw_size: std::ffi::c_uint,
    pub(crate) dw_msg_encoding_type: std::ffi::c_uint,
    pub(crate) p_cades_sign_para: *const CadesSignPara,
}

#[repr(C)]
pub(crate) struct CadesVerificationPara {
    pub(crate) dw_size: std::ffi::c_uint,
    pub(crate) p_message_content_hash: *const std::ffi::c_void,
    pub(crate) p_proxy_para: *const std::ffi::c_void,
    pub(crate) h_store: *mut std::ffi::c_void,
    pub(crate) b_reserved2: std::ffi::c_int,
    pub(crate) p_reserved3: *mut std::ffi::c_void,
    pub(crate) dw_cades_type: std::ffi::c_uint,
    pub(crate) dw_flags: std::ffi::c_uint,
}

#[repr(C)]
pub(crate) struct CadesVerifyMessagePara {
    pub(crate) dw_size: std::ffi::c_uint,
    pub(crate) p_verify_message_para: *const CryptVerifyMessagePara,
    pub(crate) p_cades_verify_para: *const CadesVerificationPara,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct FileTime {
    pub(crate) low: std::ffi::c_uint,
    pub(crate) high: std::ffi::c_uint,
}

#[repr(C)]
pub(crate) struct CadesVerificationInfo {
    pub(crate) dw_size: std::ffi::c_uint,
    pub(crate) dw_status: std::ffi::c_uint,
    pub(crate) p_signer_cert: *const std::ffi::c_void,
    pub(crate) p_signing_time: *const FileTime,
    pub(crate) p_reserved: *const FileTime,
    pub(crate) p_sig_ts_time: *const FileTime,
}

pub(crate) type FreeBlobFn = unsafe extern "system" fn(*mut CryptDataBlob) -> std::ffi::c_int;
pub(crate) type FreeInfoFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> std::ffi::c_int;
pub(crate) type SignFn = unsafe extern "system" fn(
    *const CadesSignMessagePara,
    *const u8,
    std::ffi::c_uint,
    *const std::ffi::c_char,
    *mut *mut CryptDataBlob,
) -> std::ffi::c_int;
pub(crate) type VerifyFn = unsafe extern "system" fn(
    *const CadesVerifyMessagePara,
    std::ffi::c_uint,
    *const u8,
    std::ffi::c_uint,
    std::ffi::c_uint,
    *const *const u8,
    *const std::ffi::c_uint,
    *mut *mut CadesVerificationInfo,
) -> std::ffi::c_int;
pub(crate) type EnhanceFn = unsafe extern "system" fn(
    *const CadesEnhanceMessagePara,
    std::ffi::c_uint,
    *const u8,
    std::ffi::c_uint,
    *mut *mut CryptDataBlob,
) -> std::ffi::c_int;
pub(crate) type OpenStoreFn =
    unsafe extern "system" fn(usize, *const std::ffi::c_char) -> *mut std::ffi::c_void;
pub(crate) type FindCertFn = unsafe extern "system" fn(
    *mut std::ffi::c_void,
    std::ffi::c_uint,
    std::ffi::c_uint,
    std::ffi::c_uint,
    *const std::ffi::c_void,
    *const std::ffi::c_void,
) -> *const std::ffi::c_void;
pub(crate) type FreeCertFn = unsafe extern "system" fn(*const std::ffi::c_void) -> std::ffi::c_int;
pub(crate) type CloseStoreFn =
    unsafe extern "system" fn(*mut std::ffi::c_void, std::ffi::c_uint) -> std::ffi::c_int;

pub(crate) const ASN_ENCODING: std::ffi::c_uint = 0x0001_0001;
pub(crate) const CERT_FIND_SHA1_HASH: std::ffi::c_uint = 0x0001_0000;
pub(crate) const OID_PKCS7_DATA: &std::ffi::CStr = c"1.2.840.113549.1.7.1";
pub(crate) const GOST_2012_256_OID: &std::ffi::CStr = c"1.2.643.7.1.1.2.2";

pub(crate) fn encode_wchar_nul(s: &str) -> Vec<WChar> {
    #[cfg(windows)]
    {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    #[cfg(not(windows))]
    {
        s.chars().map(u32::from).chain(std::iter::once(0)).collect()
    }
}

pub(crate) fn parse_sha1_thumbprint(raw: &str) -> Result<[u8; 20], ProblemDetails> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, ':' | ' ' | '-'))
        .collect();
    let decoded = hex::decode(&cleaned).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid hex SHA-1 certificate thumbprint: {e}"),
        )
    })?;
    let thumb: [u8; 20] = decoded.try_into().map_err(|v: Vec<u8>| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!(
                "SHA-1 certificate thumbprint must decode to 20 bytes, got {}",
                v.len()
            ),
        )
    })?;
    Ok(thumb)
}

pub(crate) fn build_sign_para(
    cades_type: u32,
    signer_cert: *const std::ffi::c_void,
    tsp: Option<&CadesServiceConnectionPara>,
) -> CadesSignPara {
    CadesSignPara {
        dw_size: size_of::<CadesSignPara>() as std::ffi::c_uint,
        dw_cades_type: cades_type,
        p_signer_cert: signer_cert,
        sz_hash_algorithm: GOST_2012_256_OID.as_ptr(),
        h_additional_store: std::ptr::null_mut(),
        p_tsp_connection_para: tsp.map_or(std::ptr::null(), |p| &raw const *p),
        p_proxy_para: std::ptr::null(),
        p_cades_extra_para: std::ptr::null_mut(),
        c_additional_ocsp: 0,
        rg_additional_ocsp: std::ptr::null(),
    }
}

pub(crate) fn build_crypt_sign_para(
    signer_cert: *const std::ffi::c_void,
    rgp_msg_cert: *const *const std::ffi::c_void,
) -> CryptSignMessagePara {
    CryptSignMessagePara {
        cb_size: size_of::<CryptSignMessagePara>() as std::ffi::c_uint,
        dw_msg_encoding_type: ASN_ENCODING,
        p_signing_cert: signer_cert,
        hash_algorithm: CryptAlgorithmIdentifier {
            psz_obj_id: GOST_2012_256_OID.as_ptr(),
            parameters: CryptDataBlob {
                cb_data: 0,
                pb_data: std::ptr::null_mut(),
            },
        },
        pv_hash_aux_info: std::ptr::null(),
        c_msg_cert: 1,
        rgp_msg_cert,
        c_msg_crl: 0,
        rgp_msg_crl: std::ptr::null(),
        c_auth_attr: 0,
        rg_auth_attr: std::ptr::null(),
        c_unauth_attr: 0,
        rg_unauth_attr: std::ptr::null(),
        dw_flags: 0,
        dw_inner_content_type: 0,
    }
}

pub(crate) fn build_tsp_para(uri_w: &[WChar]) -> CadesServiceConnectionPara {
    CadesServiceConnectionPara {
        dw_size: size_of::<CadesServiceConnectionPara>() as std::ffi::c_uint,
        wsz_uri: uri_w.as_ptr(),
        p_auth_para: std::ptr::null(),
    }
}

pub(crate) fn invoke_sign_detached(
    syms: &CadesSymbols,
    digest: &[u8; 32],
    cert_thumbprint_sha1: &[u8; 20],
    cades_type: u32,
    tsa_url: Option<&str>,
) -> Result<Vec<u8>, String> {
    let cert = syms.find_cert_sha1(cert_thumbprint_sha1)?;
    let cert_ptr = cert.0;
    let tsa_w = tsa_url.map(encode_wchar_nul);
    let tsp = tsa_w.as_deref().map(build_tsp_para);
    let cades_para = build_sign_para(cades_type, cert_ptr, tsp.as_ref());
    let sign_msg_para = build_crypt_sign_para(cert_ptr, &raw const cert_ptr);
    let msg_para = CadesSignMessagePara {
        dw_size: size_of::<CadesSignMessagePara>() as std::ffi::c_uint,
        p_sign_message_para: &raw const sign_msg_para,
        p_cades_sign_para: &raw const cades_para,
    };
    syms.sign_hash_detached(&msg_para, digest)
}

pub(crate) fn invoke_verify_detached(
    syms: &CadesSymbols,
    payload: &[u8],
    sig_der: &[u8],
) -> Result<u32, String> {
    let crypt_verify = CryptVerifyMessagePara {
        cb_size: size_of::<CryptVerifyMessagePara>() as std::ffi::c_uint,
        dw_msg_and_cert_encoding_type: ASN_ENCODING,
        h_crypt_prov: 0,
        pfn_get_signer_certificate: std::ptr::null(),
        pv_get_arg: std::ptr::null(),
    };
    let cades_verify = CadesVerificationPara {
        dw_size: size_of::<CadesVerificationPara>() as std::ffi::c_uint,
        p_message_content_hash: std::ptr::null(),
        p_proxy_para: std::ptr::null(),
        h_store: std::ptr::null_mut(),
        b_reserved2: 0,
        p_reserved3: std::ptr::null_mut(),
        dw_cades_type: 0,
        dw_flags: 0,
    };
    let para = CadesVerifyMessagePara {
        dw_size: size_of::<CadesVerifyMessagePara>() as std::ffi::c_uint,
        p_verify_message_para: &raw const crypt_verify,
        p_cades_verify_para: &raw const cades_verify,
    };
    syms.verify_detached_message(&para, payload, sig_der)
}

pub(crate) fn invoke_enhance_cades(
    syms: &CadesSymbols,
    sig_der: &[u8],
    cades_type: u32,
    tsa_url: Option<&str>,
) -> Result<Vec<u8>, String> {
    let tsa_w = tsa_url.map(encode_wchar_nul);
    let tsp = tsa_w.as_deref().map(build_tsp_para);
    let sign_para = build_sign_para(cades_type, std::ptr::null(), tsp.as_ref());
    let enh = CadesEnhanceMessagePara {
        dw_size: size_of::<CadesEnhanceMessagePara>() as std::ffi::c_uint,
        dw_msg_encoding_type: ASN_ENCODING,
        p_cades_sign_para: &raw const sign_para,
    };
    syms.enhance_signature(&enh, sig_der)
}

/// Identified SKZI product & version subject to FSB certification gate (`v2/06 §1.2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkziIdentity {
    /// Product name (e.g. `"CryptoPro CSP"`, `"ViPNet CSP"`, `"Rutoken ECP 3.0"`).
    pub product: String,
    /// Product version string (e.g. `"5.0.13003"`, `"4.0.9963"`, `"4.4.8"`).
    pub version: String,
}

/// FSB certification gate (`v2/06 §1.2`): hard-blocks CryptoPro CSP 4.0 unconditionally and
/// ViPNet CSP 4.4.8 on/after `2026-12-28` (`422 aifina.crypto.expired_skzi`).
pub fn check_skzi_fsb_gate(skzi: &SkziIdentity, as_of: BusinessDate) -> Result<(), ProblemDetails> {
    let prod = skzi.product.to_ascii_lowercase();
    let ver = skzi.version.trim();
    if prod.contains("cryptopro") && ver.starts_with("4.") {
        return Err(ProblemDetails::from_code(
            "aifina.crypto.expired_skzi",
            format!("CryptoPro CSP {ver} FSB certificate expired on 2026-01-15 (hard block)"),
        ));
    }
    if prod.contains("vipnet") && ver.starts_with("4.4.8") {
        let cutoff = BusinessDate::new(2026, 12, 28).unwrap_or(as_of);
        if as_of >= cutoff {
            return Err(ProblemDetails::from_code(
                "aifina.crypto.expired_skzi",
                format!("ViPNet CSP {ver} FSB certificate SF/124-4702 expired on 2026-12-28"),
            ));
        }
    }
    if prod.is_empty() || ver.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.crypto.expired_skzi",
            "Unknown or uncertified SKZI product/version blocked fail-closed",
        ));
    }
    Ok(())
}

/// Canonical error type for `aifina-crypto-gost`.
#[derive(Debug, Error)]
pub enum CryptoGostError {
    /// CMS/X.509 parsing or signature error.
    #[error("CMS/signature error: {0}")]
    InvalidCms(String),

    /// SKZI blocked by FSB certification gate or unavailable.
    #[error("SKZI gate error: {0}")]
    SkziBlocked(String),
}

/// Computes GOST R 34.11-2012 (Streebog-256) digest via RustCrypto `streebog >= 0.11`.
#[must_use]
pub fn streebog_256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Streebog256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

/// Computes GOST R 34.11-2012 (Streebog-512) digest via RustCrypto `streebog >= 0.11`.
#[must_use]
pub fn streebog_512(data: &[u8]) -> [u8; 64] {
    let mut hasher = Streebog512::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut arr = [0u8; 64];
    arr.copy_from_slice(&out);
    arr
}

/// Inspects a standalone DER-encoded X.509 certificate via `x509-cert >= 0.3.1` + `der >= 0.8.3`.
pub fn inspect_x509_serial_hex(cert_der: &[u8]) -> Result<String, ProblemDetails> {
    let cert = Certificate::from_der(cert_der).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid DER X.509 certificate: {e}"),
        )
    })?;
    Ok(hex::encode(
        cert.tbs_certificate().serial_number().as_bytes(),
    ))
}

/// Inspects DER-encoded CMS `SignedData` metadata using pure RustCrypto (`cms` + `x509-cert`).
pub fn inspect_cms_der(der_bytes: &[u8]) -> Result<CmsMetadata, ProblemDetails> {
    let ci = ContentInfo::from_der(der_bytes).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid DER CMS ContentInfo: {e}"),
        )
    })?;
    let sd_der = ci.content.to_der().map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("failed to re-encode CMS content: {e}"),
        )
    })?;
    let sd = SignedData::from_der(&sd_der).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid DER CMS SignedData: {e}"),
        )
    })?;

    let digest_oid = sd
        .digest_algorithms
        .iter()
        .next()
        .map_or_else(|| "unknown".to_owned(), |alg| alg.oid.to_string());

    let mut has_signing_cert_v2 = false;
    let mut has_cades_xlt1_attrs = false;
    let mut archive_v3_count = 0u32;
    let mut content_digest_hex = String::new();

    if let Some(si) = sd.signer_infos.0.iter().next() {
        if let Some(ref signed_attrs) = si.signed_attrs {
            for attr in signed_attrs.iter() {
                let oid = attr.oid.to_string();
                if oid == "1.2.840.113549.1.9.16.2.47" {
                    has_signing_cert_v2 = true;
                } else if oid == "1.2.840.113549.1.9.4"
                    && let Some(val) = attr.values.iter().next()
                    && let Ok(bytes) = val.to_der()
                {
                    content_digest_hex = hex::encode(bytes);
                }
            }
        }
        if let Some(ref unsigned_attrs) = si.unsigned_attrs {
            for attr in unsigned_attrs.iter() {
                let oid = attr.oid.to_string();
                if matches!(
                    oid.as_str(),
                    "1.2.840.113549.1.9.16.2.21"
                        | "1.2.840.113549.1.9.16.2.22"
                        | "1.2.840.113549.1.9.16.2.23"
                        | "1.2.840.113549.1.9.16.2.24"
                        | "1.2.840.113549.1.9.16.2.25"
                ) {
                    has_cades_xlt1_attrs = true;
                }
                if oid == "0.4.0.1733.2.4" {
                    archive_v3_count = archive_v3_count.saturating_add(1);
                }
            }
        }
    }

    let mut cert_serial_hex = String::new();
    let mut tsa_cert_not_after_ms = Vec::new();
    if let Some(ref certs) = sd.certificates {
        for choice in certs.0.iter() {
            if let cms::cert::CertificateChoices::Certificate(cert) = choice
                && let Ok(cert_der) = CmsEncode::to_der(cert)
                && let Ok(parsed) = Certificate::from_der(&cert_der)
            {
                extract_cert_summary(&parsed, &mut cert_serial_hex, &mut tsa_cert_not_after_ms);
            }
        }
    }

    Ok(CmsMetadata {
        digest_oid,
        content_digest_hex,
        has_signing_cert_v2,
        has_cades_xlt1_attrs_21_to_25: has_cades_xlt1_attrs,
        archive_timestamp_v3_count: archive_v3_count,
        tsa_cert_not_after_ms,
        archive_gen_times_ms: Vec::new(),
        signer_inn: None,
        signer_snils: None,
        cert_serial_hex,
    })
}

fn extract_cert_summary(
    cert: &Certificate,
    cert_serial_hex: &mut String,
    tsa_not_after_ms: &mut Vec<i64>,
) {
    if cert_serial_hex.is_empty() {
        *cert_serial_hex = hex::encode(cert.tbs_certificate().serial_number().as_bytes());
    }
    let not_after = cert
        .tbs_certificate()
        .validity()
        .not_after
        .to_unix_duration();
    if let Ok(ms) = i64::try_from(not_after.as_millis()) {
        tsa_not_after_ms.push(ms);
    }
}

/// Thin [`CryptoProvider`] adapter combining FSB certification gate, `libcades_ffi`, and RustCrypto inspection.
#[derive(Debug, Clone)]
pub struct SkziCryptoProvider {
    /// Installed SKZI identity checked against the FSB certification gate before signing.
    pub skzi: SkziIdentity,
    /// Current business date used for FSB certification expiry checks.
    pub current_date: BusinessDate,
    /// Path to `libcades.so` / `cades.dll` / `libcades.dylib`.
    pub libcades_path: String,
    /// Current Unix epoch seconds for validating [`HumanActorProof`].
    pub now_epoch_seconds: i64,
    /// Optional default RFC 3161 TSA server URL for CAdES-T / XLT1 / E-A operations.
    pub tsa_url: Option<String>,
}

impl SkziCryptoProvider {
    /// Creates a provider targeting CryptoPro CSP 5.0 R3 by default.
    #[must_use]
    pub fn new(skzi: SkziIdentity, current_date: BusinessDate, now_epoch_seconds: i64) -> Self {
        Self {
            skzi,
            current_date,
            libcades_path: "/opt/cprocsp/lib/amd64/libcades.so".to_owned(),
            now_epoch_seconds,
            tsa_url: None,
        }
    }
}

const fn cades_level_to_code(level: CadesLevel) -> u32 {
    match level {
        CadesLevel::CadesBes => CADES_BES,
        CadesLevel::CadesT => CADES_T,
        CadesLevel::CadesXLongType1 => CADES_X_LONG_TYPE_1,
        CadesLevel::CadesEA => CADES_A,
    }
}

impl CryptoProvider for SkziCryptoProvider {
    fn sign_detached(
        &self,
        req: SignRequest,
        proof: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        if !proof.is_valid_at(self.now_epoch_seconds) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof is missing, empty, or expired (> 300s)",
            ));
        }
        check_skzi_fsb_gate(&self.skzi, self.current_date)?;
        let syms = load_libcades_once(&self.libcades_path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!(
                    "certified SKZI libcades unavailable for doc `{}`: {e}",
                    req.doc_id
                ),
            )
            .with_status(503)
        })?;
        let thumb = parse_sha1_thumbprint(&req.cert_thumbprint_sha1)?;
        let der_bytes = invoke_sign_detached(
            syms,
            &req.payload_digest_streebog256,
            &thumb,
            cades_level_to_code(req.target_level),
            req.tsa_url.as_deref().or(self.tsa_url.as_deref()),
        )
        .map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!(
                    "libcades sign_detached failed for doc `{}`: {e}",
                    req.doc_id
                ),
            )
            .with_status(503)
        })?;
        Ok(CmsSignature {
            der_bytes,
            detached: true,
            level: req.target_level,
        })
    }

    fn verify_detached(
        &self,
        payload: &[u8],
        sig: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "402-FZ archival invariant violated: attached CMS signatures are forbidden",
            ));
        }
        check_skzi_fsb_gate(&self.skzi, self.current_date)?;
        let meta = self.inspect_cms_metadata(sig)?;
        let syms = load_libcades_once(&self.libcades_path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("certified SKZI libcades required for full GOST chain verification: {e}"),
            )
            .with_status(503)
        })?;
        let status_code = invoke_verify_detached(syms, payload, &sig.der_bytes).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("libcades verify_detached failed: {e}"),
            )
            .with_status(503)
        })?;
        let cades_level = if meta.archive_timestamp_v3_count > 0 {
            CadesLevel::CadesEA
        } else if meta.has_cades_xlt1_attrs_21_to_25 {
            CadesLevel::CadesXLongType1
        } else {
            sig.level
        };
        Ok(VerificationReport {
            valid: status_code == 0,
            cades_level,
            status_code,
            trusted_tsp_gen_time_ms: meta.archive_gen_times_ms.first().copied(),
            min_tsa_cert_not_after_ms: meta.tsa_cert_not_after_ms.iter().copied().min(),
            signer_inn: meta.signer_inn.unwrap_or_default(),
            signer_snils: meta.signer_snils,
            cert_serial_hex: meta.cert_serial_hex,
            skzi_product: self.skzi.product.clone(),
            skzi_version: self.skzi.version.clone(),
        })
    }

    fn enhance_cades(
        &self,
        sig: &CmsSignature,
        target: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "cannot enhance attached signature; 402-FZ requires detached CAdES",
            ));
        }
        check_skzi_fsb_gate(&self.skzi, self.current_date)?;
        let syms = load_libcades_once(&self.libcades_path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("certified SKZI libcades required to enhance to {target:?}: {e}"),
            )
            .with_status(503)
        })?;
        let der_bytes = invoke_enhance_cades(
            syms,
            &sig.der_bytes,
            cades_level_to_code(target),
            self.tsa_url.as_deref(),
        )
        .map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("libcades enhance_cades({target:?}) failed: {e}"),
            )
            .with_status(503)
        })?;
        Ok(CmsSignature {
            der_bytes,
            detached: true,
            level: target,
        })
    }

    fn inspect_cms_metadata(&self, sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "attached CMS signatures are forbidden by 402-FZ policy",
            ));
        }
        inspect_cms_der(&sig.der_bytes)
    }
}
