//! Thin `CryptoProvider` adapter over certified SKZI (`libcades_ffi.rs <= 200 LOC` +
//! `cryptoki >= 0.12.1`) and pure-Rust RustCrypto (`cms >= 0.2.3`, `x509-cert >= 0.3.1`,
//! `der >= 0.8.3`, `streebog >= 0.11`) plus compressed 7-step MChD `003` (`<= 250 LOC`).
//!
//! Enforces `00-ARCHITECTURE-OVERRIDE.md §5`: zero hand-rolled GOST elliptic curve / CMS
//! wheels (`gost_verify.rs`, `cades_enhancer.rs`, and `gost3410` permanently removed).

mod cades_a_ats_v3;
pub use cms_inspection::latest_tsa_window;
mod provider;
pub use provider::SkziCryptoProvider;
mod cms_inspection;
pub use cms_inspection::inspect_cms_der;
pub use cms_inspection::inspect_x509_serial_hex;
pub use cms_inspection::streebog_256;
pub use cms_inspection::streebog_512;
pub mod detached_signature;
pub(crate) use detached_signature::invoke_enhance_cades;
pub(crate) use detached_signature::invoke_sign_detached;
pub(crate) use detached_signature::invoke_verify_detached;
pub(crate) use detached_signature::parse_sha1_thumbprint;

pub mod libcades_ffi;
pub mod mchd_003;
#[cfg(target_os = "linux")]
pub mod mlock_rag_dek;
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
        return Err(aifina_core::problem_from_code(
            "aifina.crypto.expired_skzi",
            format!("CryptoPro CSP {ver} FSB certificate expired on 2026-01-15 (hard block)"),
        ));
    }
    if prod.contains("vipnet") && ver.starts_with("4.4.8") {
        let cutoff = BusinessDate::new(2026, 12, 28).unwrap_or(as_of);
        if as_of >= cutoff {
            return Err(aifina_core::problem_from_code(
                "aifina.crypto.expired_skzi",
                format!("ViPNet CSP {ver} FSB certificate SF/124-4702 expired on 2026-12-28"),
            ));
        }
    }
    if prod.is_empty() || ver.is_empty() {
        return Err(aifina_core::problem_from_code(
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
