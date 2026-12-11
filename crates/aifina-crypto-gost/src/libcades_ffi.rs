//! Thin (`<= 200 LOC`) `libcades` FFI loader (`OnceLock` CPCSP-15604) and RAII guards.

use std::ffi::{CString, c_int, c_uint, c_void};
use std::ptr;

use crate::{
    ASN_ENCODING, CERT_FIND_SHA1_HASH, CadesEnhanceMessagePara, CadesSignMessagePara,
    CadesVerifyMessagePara, FreeBlobFn, FreeCertFn, FreeInfoFn, OID_PKCS7_DATA, OpenStoreFn,
};
pub use crate::{
    CADES_A, CADES_BES, CADES_T, CADES_X_LONG_TYPE_1, CadesSymbols, CryptDataBlob, SkziIdentity,
    WChar, check_skzi_fsb_gate, load_libcades_once,
};

macro_rules! cades_guards {
    ($($name:ident($ptr:ty, $fn_ty:ty, $doc:literal);)+) => {$(
        #[doc = $doc]
        pub struct $name(pub(crate) $ptr, $fn_ty);
        impl $name {
            /// Wraps a `libcades`/`libcapi20` handle freed automatically on drop.
            #[must_use]
            pub const fn new(p: $ptr, f: $fn_ty) -> Self { Self(p, f) }
        }
        impl Drop for $name {
            #[allow(unsafe_code)]
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: `self.0` was allocated by `libcades`/`libcapi20` and freed once.
                    unsafe { (self.1)(self.0) };
                }
            }
        }
    )+};
}
cades_guards! {
    BlobGuard(*mut CryptDataBlob, FreeBlobFn, "RAII guard calling `CadesFreeBlob`.");
    InfoGuard(*mut c_void, FreeInfoFn, "RAII guard calling `CadesFreeVerificationInfo`.");
    CertGuard(*const c_void, FreeCertFn, "RAII guard calling `CertFreeCertificateContext`.");
}

impl CadesSymbols {
    #[allow(unsafe_code)]
    pub(crate) fn find_cert_sha1(&self, thumb: &[u8; 20]) -> Result<CertGuard, String> {
        let blob = CryptDataBlob {
            cb_data: 20,
            pb_data: thumb.as_ptr().cast_mut(),
        };
        // SAFETY: `"MY"` and `blob` stay live for the synchronous CAPI calls; store is closed.
        let ctx = unsafe {
            let store = (self.open_store)(0, c"MY".as_ptr());
            if store.is_null() {
                return Err("CertOpenSystemStoreA(MY) failed".to_owned());
            }
            let c = (self.find_cert)(
                store,
                ASN_ENCODING,
                0,
                CERT_FIND_SHA1_HASH,
                (&raw const blob).cast(),
                ptr::null(),
            );
            (self.close_store)(store, 0);
            c
        };
        if ctx.is_null() {
            return Err("signer cert not found for requested SHA-1 thumbprint".to_owned());
        }
        Ok(CertGuard::new(ctx, self.free_cert))
    }

    #[allow(unsafe_code)]
    pub(crate) fn sign_hash_detached(
        &self,
        para: &CadesSignMessagePara,
        d: &[u8; 32],
    ) -> Result<Vec<u8>, String> {
        let mut out = ptr::null_mut();
        // SAFETY: `para` (`CadesSignMessagePara`), `d`, and `OID_PKCS7_DATA` stay live.
        let ok = unsafe {
            (self.sign_hash)(para, d.as_ptr(), 32, OID_PKCS7_DATA.as_ptr(), &raw mut out)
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

#[cfg(unix)]
#[allow(unsafe_code)]
fn resolve_fn<F: Copy>(h: *mut c_void, name: &str) -> Result<F, String> {
    let cn = CString::new(name).map_err(|e| e.to_string())?;
    // SAFETY: `h` is a live `dlopen` handle and `cn` is NUL-terminated.
    let p = unsafe { libc::dlsym(h, cn.as_ptr()) };
    if p.is_null() {
        return Err(format!("missing libcades/libcapi20 symbol `{name}`"));
    }
    // SAFETY: Caller passes the exact `cades.h`/`wincrypt.h` `extern "system"` fn pointer type.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&p) })
}

#[cfg(unix)]
#[allow(unsafe_code)]
pub(crate) fn load_libcades_inner(lib_path: &str) -> Result<CadesSymbols, String> {
    let c_path = CString::new(lib_path).map_err(|e| format!("invalid libcades path: {e}"))?;
    // SAFETY: `c_path` is NUL-terminated; handle is intentionally leaked per CPCSP-15604.
    let h = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if h.is_null() {
        return Err(format!("libcades not available at `{lib_path}`"));
    }
    let ch = if resolve_fn::<OpenStoreFn>(h, "CertOpenSystemStoreA").is_ok() {
        h
    } else {
        crate::capi_candidate_paths(lib_path)
            .into_iter()
            // SAFETY: Candidate path is NUL-terminated; handle leaked per CPCSP-15604.
            .map(|cp| unsafe { libc::dlopen(cp.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) })
            .find(|cand| !cand.is_null())
            .unwrap_or(h)
    };
    Ok(CadesSymbols {
        _cades_handle: h as usize,
        _capi_handle: ch as usize,
        sign_hash: resolve_fn(h, "CadesSignHash")?,
        verify_detached: resolve_fn(h, "CadesVerifyDetachedMessage")?,
        enhance_message: resolve_fn(h, "CadesEnhanceMessage")?,
        free_blob: resolve_fn(h, "CadesFreeBlob")?,
        free_verify_info: resolve_fn(h, "CadesFreeVerificationInfo")?,
        open_store: resolve_fn(ch, "CertOpenSystemStoreA")?,
        find_cert: resolve_fn(ch, "CertFindCertificateInStore")?,
        free_cert: resolve_fn(ch, "CertFreeCertificateContext")?,
        close_store: resolve_fn(ch, "CertCloseStore")?,
    })
}

#[cfg(not(unix))]
pub(crate) fn load_libcades_inner(lib_path: &str) -> Result<CadesSymbols, String> {
    Err(format!(
        "libcades loader for `{lib_path}` requires Unix dlopen"
    ))
}
