use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::ptr;

use aifina_ports::{OsSecretError, OsSecretStorePort};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use zeroize::Zeroizing;

use super::{DPAPI_SLOT1_ENTROPY, NativeOsSecretStore};

fn blob_path(dir: &std::path::Path, key_id: &str) -> PathBuf {
    let safe_id: String = key_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("slot1_{safe_id}.dpapi"))
}

#[allow(unsafe_code)]
fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>, OsSecretError> {
    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plaintext.len())
            .map_err(|_| OsSecretError::OsVaultUnavailable("blob too large".into()))?,
        pbData: plaintext.as_ptr().cast_mut(),
    };
    let mut entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_SLOT1_ENTROPY.len() as u32,
        pbData: DPAPI_SLOT1_ENTROPY.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: `in_blob` and `entropy` point to valid initialized slices; `out_blob` is writable
    // and its Win32-allocated `pbData` is freed with `LocalFree` immediately after copying.
    let ok = unsafe {
        CryptProtectData(
            &raw mut in_blob,
            ptr::null(),
            &raw mut entropy,
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return Err(OsSecretError::OsVaultUnavailable(
            "Win32 CryptProtectData failed".to_owned(),
        ));
    }
    // SAFETY: `out_blob.pbData` holds `out_blob.cbData` valid bytes allocated by DPAPI.
    let protected = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        let _ = LocalFree(out_blob.pbData.cast());
        vec
    };
    Ok(protected)
}

#[allow(unsafe_code)]
fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(ciphertext.len())
            .map_err(|_| OsSecretError::OsVaultUnreadable("dpapi blob too large".into()))?,
        pbData: ciphertext.as_ptr().cast_mut(),
    };
    let mut entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_SLOT1_ENTROPY.len() as u32,
        pbData: DPAPI_SLOT1_ENTROPY.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: `in_blob` and `entropy` point to valid slices; `out_blob.pbData` is zeroed
    // and released with `LocalFree` after copying into `Zeroizing<[u8; 32]>`.
    let ok = unsafe {
        CryptUnprotectData(
            &raw mut in_blob,
            ptr::null_mut(),
            &raw mut entropy,
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return Err(OsSecretError::OsVaultUnreadable(
            "Win32 CryptUnprotectData failed (possible AD password reset)".to_owned(),
        ));
    }
    // SAFETY: `out_blob.pbData` holds `out_blob.cbData` bytes; wipe before `LocalFree`.
    let result = unsafe {
        let slice = std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
        let res = if slice.len() == 32 {
            let mut out = Zeroizing::new([0u8; 32]);
            out.copy_from_slice(slice);
            Ok(out)
        } else {
            Err(OsSecretError::OsVaultUnreadable(
                "DPAPI plaintext length != 32".to_owned(),
            ))
        };
        zeroize::Zeroize::zeroize(slice);
        let _ = LocalFree(out_blob.pbData.cast());
        res
    };
    result
}

impl OsSecretStorePort for NativeOsSecretStore {
    fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| OsSecretError::OsVaultUnavailable("dpapi io_lock poisoned".to_owned()))?;
        fs::create_dir_all(&self.vault_dir)
            .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
        let protected = dpapi_protect(kek.as_slice())?;
        let final_path = blob_path(&self.vault_dir, key_id);
        let tmp_path = final_path.with_extension("dpapi.tmp");
        {
            let mut f = fs::File::create(&tmp_path)
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            f.write_all(&protected)
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            f.sync_all()
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
        }
        fs::rename(&tmp_path, &final_path)
            .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))
    }

    fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| OsSecretError::OsVaultUnavailable("dpapi io_lock poisoned".to_owned()))?;
        let path = blob_path(&self.vault_dir, key_id);
        if !path.exists() {
            return Err(OsSecretError::NotFound(key_id.to_owned()));
        }
        let bytes = fs::read(&path).map_err(|e| OsSecretError::OsVaultUnreadable(e.to_string()))?;
        dpapi_unprotect(&bytes)
    }

    fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| OsSecretError::OsVaultUnavailable("dpapi io_lock poisoned".to_owned()))?;
        let path = blob_path(&self.vault_dir, key_id);
        if path.exists() {
            fs::remove_file(&path).map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
        }
        Ok(())
    }
}
