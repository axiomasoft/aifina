//! Thin (`<= 200 LOC`) `libcades` FFI loader (`OnceLock` CPCSP-15604) and FSB SKZI certification gate.

use std::ffi::{CString, c_int, c_uint, c_void};
use std::sync::OnceLock;

use aifina_core::{BusinessDate, ProblemDetails};

/// Platform wide character (`u16` on Windows, `u32` on Unix per `cades.h` `sizeof(wchar_t)`).
#[cfg(windows)]
pub type WChar = u16;
/// Platform wide character (`u16` on Windows, `u32` on Unix per `cades.h` `sizeof(wchar_t)`).
#[cfg(not(windows))]
pub type WChar = u32;

/// CAdES-BES constant (`0x01`).
pub const CADES_BES: u32 = 0x01;
/// CAdES-X Long Type 1 constant (`0x5d`).
pub const CADES_X_LONG_TYPE_1: u32 = 0x5d;
/// CAdES-E-A archival constant (`0xdd`).
pub const CADES_A: u32 = 0xdd;

/// Raw `CRYPT_DATA_BLOB` layout compatible with `libcades`.
#[repr(C)]
pub struct CryptDataBlob {
    /// Byte length of `pb_data`.
    pub cb_data: c_uint,
    /// Pointer allocated by `libcades`.
    pub pb_data: *mut u8,
}

type CadesFreeBlobFn = unsafe extern "system" fn(*mut CryptDataBlob) -> c_int;
type CadesFreeVerifyInfoFn = unsafe extern "system" fn(*mut c_void) -> c_int;

/// Dynamically loaded `libcades` symbols held in a process-lifetime `OnceLock` (CPCSP-15604: never `dlclose`).
pub struct CadesSymbols {
    _lib_handle: usize,
    /// `CadesFreeBlob` symbol.
    pub free_blob: CadesFreeBlobFn,
    /// `CadesFreeVerificationInfo` symbol.
    pub free_verify_info: CadesFreeVerifyInfoFn,
}

static CADES_SYMBOLS: OnceLock<Result<CadesSymbols, String>> = OnceLock::new();

/// RAII guard calling `CadesFreeBlob` on drop.
pub struct BlobGuard {
    blob: *mut CryptDataBlob,
    free_fn: CadesFreeBlobFn,
}

impl BlobGuard {
    /// Wraps a non-null `libcades`-allocated blob pointer.
    #[must_use]
    pub const fn new(blob: *mut CryptDataBlob, free_fn: CadesFreeBlobFn) -> Self {
        Self { blob, free_fn }
    }
}

impl Drop for BlobGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.blob.is_null() {
            // SAFETY: `self.blob` was allocated by `libcades` and is freed at most once on drop.
            unsafe { (self.free_fn)(self.blob) };
        }
    }
}

/// RAII guard calling `CadesFreeVerificationInfo` on drop.
pub struct InfoGuard {
    info: *mut c_void,
    free_fn: CadesFreeVerifyInfoFn,
}

impl InfoGuard {
    /// Wraps a non-null `libcades` verification info pointer.
    #[must_use]
    pub const fn new(info: *mut c_void, free_fn: CadesFreeVerifyInfoFn) -> Self {
        Self { info, free_fn }
    }
}

impl Drop for InfoGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.info.is_null() {
            // SAFETY: `self.info` was allocated by `libcades` and is freed at most once on drop.
            unsafe { (self.free_fn)(self.info) };
        }
    }
}

/// Loads `libcades` at most once per process via `OnceLock` without ever calling `dlclose` (CPCSP-15604).
pub fn load_libcades_once(lib_path: &str) -> Result<&'static CadesSymbols, String> {
    CADES_SYMBOLS
        .get_or_init(|| load_libcades_inner(lib_path))
        .as_ref()
        .map_err(Clone::clone)
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn load_libcades_inner(lib_path: &str) -> Result<CadesSymbols, String> {
    let c_path = CString::new(lib_path).map_err(|e| format!("invalid libcades path: {e}"))?;
    // SAFETY: `c_path` is a NUL-terminated path; handle is intentionally leaked per CPCSP-15604.
    let handle = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        return Err(format!("libcades not available at `{lib_path}`"));
    }
    let sym_free_blob = resolve_unix_sym(handle, "CadesFreeBlob")?;
    let sym_free_info = resolve_unix_sym(handle, "CadesFreeVerificationInfo")?;
    // SAFETY: Symbol pointers match the documented `libcades` `extern "system"` signatures.
    let free_blob: CadesFreeBlobFn = unsafe { std::mem::transmute(sym_free_blob) };
    // SAFETY: Symbol pointers match the documented `libcades` `extern "system"` signatures.
    let free_verify_info: CadesFreeVerifyInfoFn = unsafe { std::mem::transmute(sym_free_info) };
    Ok(CadesSymbols {
        _lib_handle: handle as usize,
        free_blob,
        free_verify_info,
    })
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn resolve_unix_sym(handle: *mut c_void, name: &str) -> Result<*mut c_void, String> {
    let c_name = CString::new(name).map_err(|e| e.to_string())?;
    // SAFETY: `handle` is a live `dlopen` handle and `c_name` is NUL-terminated.
    let sym = unsafe { libc::dlsym(handle, c_name.as_ptr()) };
    if sym.is_null() {
        return Err(format!("missing libcades symbol `{name}`"));
    }
    Ok(sym)
}

#[cfg(not(unix))]
fn load_libcades_inner(lib_path: &str) -> Result<CadesSymbols, String> {
    let _ = ptr::null::<u8>();
    Err(format!(
        "libcades dynamic loader stub for `{lib_path}` on non-Unix host"
    ))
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
