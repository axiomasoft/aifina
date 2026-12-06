//! Thin (`<= 200 LOC`) `libcades` FFI loader (`OnceLock` CPCSP-15604) and RAII guards.

use std::collections::HashMap;
use std::ffi::{CString, c_int, c_uint, c_void};
use std::ptr;
use std::sync::{Mutex, OnceLock};

pub use crate::{
    CADES_A, CADES_BES, CADES_T, CADES_X_LONG_TYPE_1, CryptDataBlob, SkziIdentity, WChar,
    check_skzi_fsb_gate,
};
use crate::{
    CadesEnhanceMessagePara, CadesSignPara, CadesVerifyMessagePara, EnhanceFn, FreeBlobFn,
    FreeInfoFn, GOST_2012_256_OID, SignFn, VerifyFn,
};

/// Dynamically loaded `libcades` symbols held for process lifetime (CPCSP-15604: never `dlclose`).
pub struct CadesSymbols {
    _lib_handle: usize,
    sign_hash: SignFn,
    verify_detached: VerifyFn,
    enhance_message: EnhanceFn,
    /// `CadesFreeBlob` symbol.
    pub free_blob: FreeBlobFn,
    /// `CadesFreeVerificationInfo` symbol.
    pub free_verify_info: FreeInfoFn,
}

static CADES_CACHE: OnceLock<Mutex<HashMap<String, &'static CadesSymbols>>> = OnceLock::new();

macro_rules! cades_guard {
    ($name:ident, $ptr:ty, $fn_ty:ty, $doc:literal) => {
        #[doc = $doc]
        pub struct $name(*mut $ptr, $fn_ty);
        impl $name {
            /// Wraps a `libcades`-allocated pointer freed automatically on drop.
            #[must_use]
            pub const fn new(p: *mut $ptr, f: $fn_ty) -> Self {
                Self(p, f)
            }
        }
        impl Drop for $name {
            #[allow(unsafe_code)]
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: `self.0` was allocated by `libcades` and is freed at most once on drop.
                    unsafe { (self.1)(self.0) };
                }
            }
        }
    };
}
cades_guard!(
    BlobGuard,
    CryptDataBlob,
    FreeBlobFn,
    "RAII guard calling `CadesFreeBlob` on drop."
);
cades_guard!(
    InfoGuard,
    c_void,
    FreeInfoFn,
    "RAII guard calling `CadesFreeVerificationInfo` on drop."
);

impl CadesSymbols {
    #[allow(unsafe_code)]
    pub(crate) fn sign_hash_detached(
        &self,
        para: &CadesSignPara,
        d: &[u8; 32],
    ) -> Result<Vec<u8>, String> {
        let mut out = ptr::null_mut();
        // SAFETY: `para`, `d`, and `GOST_2012_256_OID` are valid for the FFI call duration.
        let ok = unsafe {
            (self.sign_hash)(
                para,
                d.as_ptr(),
                32,
                GOST_2012_256_OID.as_ptr(),
                &raw mut out,
            )
        };
        let _g = BlobGuard::new(out, self.free_blob);
        copy_blob_out(ok, out, "CadesSignHash")
    }

    #[allow(unsafe_code)]
    pub(crate) fn verify_detached_message(
        &self,
        para: &CadesVerifyMessagePara,
        payload: &[u8],
        sig: &[u8],
    ) -> Result<u32, String> {
        let p_ptr = payload.as_ptr();
        let p_len = c_uint::try_from(payload.len()).map_err(|_| "payload too large".to_owned())?;
        let s_len = c_uint::try_from(sig.len()).map_err(|_| "signature too large".to_owned())?;
        let mut info = ptr::null_mut();
        // SAFETY: `para`, `sig`, and `payload` pointers are valid for the FFI call duration.
        let ok = unsafe {
            (self.verify_detached)(
                para,
                0,
                sig.as_ptr(),
                s_len,
                1,
                &raw const p_ptr,
                &raw const p_len,
                &raw mut info,
            )
        };
        let _g = InfoGuard::new(info.cast(), self.free_verify_info);
        if ok == 0 || info.is_null() {
            return Err("CadesVerifyDetachedMessage failed".to_owned());
        }
        // SAFETY: `info` is non-null and initialized by `CadesVerifyDetachedMessage`.
        Ok(unsafe { (*info).dw_status })
    }

    #[allow(unsafe_code)]
    pub(crate) fn enhance_signature(
        &self,
        enh: &CadesEnhanceMessagePara,
        sig: &[u8],
    ) -> Result<Vec<u8>, String> {
        let s_len = c_uint::try_from(sig.len()).map_err(|_| "signature too large".to_owned())?;
        let mut out = ptr::null_mut();
        // SAFETY: `enh` and `sig` are valid for the FFI call duration.
        let ok = unsafe { (self.enhance_message)(enh, 0, sig.as_ptr(), s_len, &raw mut out) };
        let _g = BlobGuard::new(out, self.free_blob);
        copy_blob_out(ok, out, "CadesEnhanceMessage")
    }
}

#[allow(unsafe_code)]
fn copy_blob_out(ok: c_int, blob: *mut CryptDataBlob, op: &str) -> Result<Vec<u8>, String> {
    if ok == 0 || blob.is_null() {
        return Err(format!("{op} returned failure"));
    }
    // SAFETY: `blob` is non-null and initialized by `libcades`; `pb_data` has `cb_data` bytes.
    let (len, data) = unsafe { ((*blob).cb_data as usize, (*blob).pb_data) };
    if len == 0 || data.is_null() {
        return Err(format!("{op} returned empty blob"));
    }
    // SAFETY: `data` points to `len` initialized bytes alive until `BlobGuard` drops.
    Ok(unsafe { std::slice::from_raw_parts(data, len) }.to_vec())
}

/// Loads `libcades` at most once per path via `OnceLock` without ever calling `dlclose` (CPCSP-15604).
pub fn load_libcades_once(lib_path: &str) -> Result<&'static CadesSymbols, String> {
    let mut cache = CADES_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|_| "libcades cache poisoned".to_owned())?;
    if let Some(&syms) = cache.get(lib_path) {
        return Ok(syms);
    }
    let leaked: &'static CadesSymbols = Box::leak(Box::new(load_libcades_inner(lib_path)?));
    cache.insert(lib_path.to_owned(), leaked);
    Ok(leaked)
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn resolve_fn<F: Copy>(h: *mut c_void, name: &str) -> Result<F, String> {
    let cn = CString::new(name).map_err(|e| e.to_string())?;
    // SAFETY: `h` is a live `dlopen` handle and `cn` is NUL-terminated.
    let p = unsafe { libc::dlsym(h, cn.as_ptr()) };
    if p.is_null() {
        return Err(format!("missing libcades symbol `{name}`"));
    }
    // SAFETY: Caller passes the exact `cades.h` `extern "system"` fn pointer type for `name`.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&p) })
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn load_libcades_inner(lib_path: &str) -> Result<CadesSymbols, String> {
    let c_path = CString::new(lib_path).map_err(|e| format!("invalid libcades path: {e}"))?;
    // SAFETY: `c_path` is NUL-terminated; handle is intentionally leaked per CPCSP-15604.
    let h = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if h.is_null() {
        return Err(format!("libcades not available at `{lib_path}`"));
    }
    Ok(CadesSymbols {
        _lib_handle: h as usize,
        sign_hash: resolve_fn(h, "CadesSignHash")?,
        verify_detached: resolve_fn(h, "CadesVerifyDetachedMessage")?,
        enhance_message: resolve_fn(h, "CadesEnhanceMessage")?,
        free_blob: resolve_fn(h, "CadesFreeBlob")?,
        free_verify_info: resolve_fn(h, "CadesFreeVerificationInfo")?,
    })
}

#[cfg(not(unix))]
fn load_libcades_inner(lib_path: &str) -> Result<CadesSymbols, String> {
    Err(format!(
        "libcades dynamic loader for `{lib_path}` requires Unix dlopen"
    ))
}
