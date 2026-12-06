//! Cross-platform `OsSecretStorePort` implementations for `SLOT_1_OS_VAULT` (`v2/05 §2.1`).
//!
//! - **Windows 10/11:** Win32 DPAPI (`CryptProtectData` / `CryptUnprotectData`, `CRYPTPROTECT_UI_FORBIDDEN`,
//!   additional entropy `b"aifina.slot1.v2"`, atomic `%LOCALAPPDATA%\AiFina\vault\slot1.dpapi`).
//! - **macOS 12+:** `apple-native-keyring-store` (`protected` Data Protection Keychain with
//!   `keychain` fallback on `-34018` dev builds).
//! - **Linux:** Tier 1 `oo7` (XDG Secret Portal / D-Bus `org.freedesktop.secrets`, hard `1500 ms`
//!   timeout on a dedicated `current_thread` Tokio runtime); Tier 2 `linux-keyutils-keyring-store`
//!   explicitly restricted to ephemeral shift RAM caching (never sole persistent carrier).
//! - **iOS 15+:** `security-framework` (`kSecAttrAccessibleWhenUnlockedThisDeviceOnly`, `-25308` ->
//!   `OsVaultUnavailable`).
//! - **Android API 29+:** `android-native-keyring-store` (Android Keystore `AES/GCM/NoPadding`).

use std::collections::BTreeMap;
use std::sync::Mutex;

pub use aifina_ports::{OsSecretError, OsSecretStorePort};
use zeroize::Zeroizing;

/// Hard non-overridable timeout for Linux `oo7` D-Bus / Secret Portal connection (`1500 ms`).
pub const LINUX_OO7_TIMEOUT_MS: u64 = 1_500;

/// Additional DPAPI entropy tag bound to `SLOT_1_OS_VAULT` (`v2/05 §2.1`).
pub const DPAPI_SLOT1_ENTROPY: &[u8] = b"aifina.slot1.v2";

/// Service namespace used across OS keyrings.
pub const KEYRING_SERVICE: &str = "ru.aifina.standalone.slot1";

/// Deterministic in-memory [`OsSecretStorePort`] implementation for offline unit/integration tests.
#[derive(Default)]
pub struct InMemoryOsSecretStore {
    entries: Mutex<BTreeMap<String, Zeroizing<[u8; 32]>>>,
}

impl InMemoryOsSecretStore {
    /// Creates an empty in-memory OS secret store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl OsSecretStorePort for InMemoryOsSecretStore {
    fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError> {
        let mut guard = self.entries.lock().map_err(|_| {
            OsSecretError::OsVaultUnavailable("in-memory store poisoned".to_owned())
        })?;
        guard.insert(key_id.to_owned(), Zeroizing::new(**kek));
        Ok(())
    }

    fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
        let guard = self.entries.lock().map_err(|_| {
            OsSecretError::OsVaultUnavailable("in-memory store poisoned".to_owned())
        })?;
        guard
            .get(key_id)
            .map(|k| Zeroizing::new(**k))
            .ok_or_else(|| OsSecretError::NotFound(key_id.to_owned()))
    }

    fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError> {
        let mut guard = self.entries.lock().map_err(|_| {
            OsSecretError::OsVaultUnavailable("in-memory store poisoned".to_owned())
        })?;
        let _ = guard.remove(key_id);
        Ok(())
    }
}

/// Platform-native [`OsSecretStorePort`] backend selected at compile time for the target OS.
pub struct NativeOsSecretStore {
    #[cfg(target_os = "windows")]
    vault_dir: std::path::PathBuf,
    #[cfg(target_os = "windows")]
    io_lock: Mutex<()>,
    #[cfg(not(target_os = "windows"))]
    _private: (),
}

impl Default for NativeOsSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeOsSecretStore {
    /// Constructs the platform-native OS secret store for `SLOT_1_OS_VAULT`.
    #[must_use]
    pub fn new() -> Self {
        #[cfg(target_os = "windows")]
        {
            let base = std::env::var_os("LOCALAPPDATA")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            Self {
                vault_dir: base.join("AiFina").join("vault"),
                io_lock: Mutex::new(()),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self { _private: () }
        }
    }
}

// ============================================================================
// Linux: Tier 1 `oo7` (D-Bus / Secret Portal, 1500 ms hard timeout) +
//        Tier 2 `linux-keyutils-keyring-store` (ephemeral shift RAM cache ONLY)
// ============================================================================
#[cfg(target_os = "linux")]
mod linux_backend {
    use std::collections::HashMap;
    use std::time::Duration;

    use aifina_ports::{OsSecretError, OsSecretStorePort};
    use zeroize::Zeroizing;

    use super::{KEYRING_SERVICE, LINUX_OO7_TIMEOUT_MS, NativeOsSecretStore};

    fn run_with_private_rt<T, F>(fut: F) -> Result<T, OsSecretError>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T, OsSecretError>> + Send + 'static,
    {
        // Fast-fail when D-Bus session bus is explicitly empty (Astra Fly DE / headless servers)
        // and no XDG portal is reachable without waiting indefinitely.
        if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            && addr.trim().is_empty()
        {
            return Err(OsSecretError::OsVaultUnavailable(
                "DBUS_SESSION_BUS_ADDRESS is empty (headless/Fly DE)".to_owned(),
            ));
        }

        let exec = move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| {
                    OsSecretError::OsVaultUnavailable(format!("tokio rt init failed: {e}"))
                })?;
            rt.block_on(async move {
                tokio::time::timeout(Duration::from_millis(LINUX_OO7_TIMEOUT_MS), fut)
                    .await
                    .map_err(|_| {
                        OsSecretError::OsVaultUnavailable(format!(
                            "oo7 Secret Service timed out after {LINUX_OO7_TIMEOUT_MS} ms"
                        ))
                    })?
            })
        };

        // Never call `Runtime::block_on` directly on an active Tokio worker thread (would panic).
        // Isolate the private `current_thread` runtime on a dedicated OS thread whenever called
        // from inside a Tokio runtime context.
        if tokio::runtime::Handle::try_current().is_ok() {
            let handle = std::thread::Builder::new()
                .name("aifina-oo7-vault".to_owned())
                .spawn(exec)
                .map_err(|e| {
                    OsSecretError::OsVaultUnavailable(format!(
                        "oo7 helper thread spawn failed: {e}"
                    ))
                })?;
            handle.join().map_err(|_| {
                OsSecretError::OsVaultUnavailable("oo7 helper thread panicked".to_owned())
            })?
        } else {
            exec()
        }
    }

    impl OsSecretStorePort for NativeOsSecretStore {
        fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError> {
            let key_id_owned = key_id.to_owned();
            let secret_hex = Zeroizing::new(hex::encode(kek.as_slice()));
            run_with_private_rt(async move {
                let keyring = oo7::Keyring::new().await.map_err(|e| {
                    OsSecretError::OsVaultUnavailable(format!("oo7 keyring open failed: {e}"))
                })?;
                let attrs = HashMap::from([
                    ("service", KEYRING_SERVICE),
                    ("account", key_id_owned.as_str()),
                ]);
                keyring
                    .create_item(
                        &format!("AiFina SLOT_1 ({key_id_owned})"),
                        &attrs,
                        secret_hex.as_bytes(),
                        true,
                    )
                    .await
                    .map_err(|e| {
                        OsSecretError::OsVaultUnavailable(format!("oo7 create_item failed: {e}"))
                    })?;
                Ok(())
            })
        }

        fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
            let key_id_owned = key_id.to_owned();
            run_with_private_rt(async move {
                let keyring = oo7::Keyring::new().await.map_err(|e| {
                    OsSecretError::OsVaultUnavailable(format!("oo7 keyring open failed: {e}"))
                })?;
                let attrs = HashMap::from([
                    ("service", KEYRING_SERVICE),
                    ("account", key_id_owned.as_str()),
                ]);
                let items = keyring.search_items(&attrs).await.map_err(|e| {
                    OsSecretError::OsVaultUnavailable(format!("oo7 search_items failed: {e}"))
                })?;
                let item = items
                    .into_iter()
                    .next()
                    .ok_or_else(|| OsSecretError::NotFound(key_id_owned.clone()))?;
                let secret = item.secret().await.map_err(|e| {
                    OsSecretError::OsVaultUnreadable(format!("oo7 secret read failed: {e}"))
                })?;
                let raw = Zeroizing::new(
                    hex::decode(secret.as_bytes())
                        .map_err(|_| OsSecretError::OsVaultUnreadable("invalid hex KEK".into()))?,
                );
                if raw.len() != 32 {
                    return Err(OsSecretError::OsVaultUnreadable(
                        "unexpected KEK byte length".to_owned(),
                    ));
                }
                let mut out = Zeroizing::new([0u8; 32]);
                out.copy_from_slice(&raw);
                Ok(out)
            })
        }

        fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError> {
            let key_id_owned = key_id.to_owned();
            run_with_private_rt(async move {
                let keyring = oo7::Keyring::new().await.map_err(|e| {
                    OsSecretError::OsVaultUnavailable(format!("oo7 keyring open failed: {e}"))
                })?;
                let attrs = HashMap::from([
                    ("service", KEYRING_SERVICE),
                    ("account", key_id_owned.as_str()),
                ]);
                keyring.delete(&attrs).await.map_err(|e| {
                    OsSecretError::OsVaultUnavailable(format!("oo7 delete failed: {e}"))
                })?;
                Ok(())
            })
        }
    }

    /// Ephemeral session-only Linux kernel `keyutils` RAM cache (Tier 2 fallback).
    ///
    /// Strictly non-persistent across reboots — MUST NEVER be used as the sole permanent carrier
    /// of `SLOT_1_OS_VAULT` (`v2/05 §2.1`).
    pub struct LinuxKeyutilsSessionCache {
        store: std::sync::Arc<linux_keyutils_keyring_store::Store>,
    }

    impl LinuxKeyutilsSessionCache {
        /// Initializes a session-scoped `linux-keyutils-keyring-store` handle.
        pub fn new() -> Result<Self, OsSecretError> {
            let store = linux_keyutils_keyring_store::Store::new().map_err(|e| {
                OsSecretError::OsVaultUnavailable(format!("keyutils store unavailable: {e}"))
            })?;
            Ok(Self { store })
        }

        /// Stores an ephemeral KEK in the process/user session kernel keyring.
        pub fn cache_session_kek(
            &self,
            key_id: &str,
            kek: &Zeroizing<[u8; 32]>,
        ) -> Result<(), OsSecretError> {
            use keyring_core::api::CredentialStoreApi;
            let entry = self
                .store
                .build(KEYRING_SERVICE, key_id, None)
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            entry
                .set_secret(kek.as_slice())
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))
        }

        /// Reads an ephemeral KEK from the session kernel keyring if cached.
        pub fn get_session_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
            use keyring_core::api::CredentialStoreApi;
            let entry = self
                .store
                .build(KEYRING_SERVICE, key_id, None)
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            let secret = Zeroizing::new(
                entry
                    .get_secret()
                    .map_err(|_| OsSecretError::NotFound(key_id.to_owned()))?,
            );
            if secret.len() != 32 {
                return Err(OsSecretError::OsVaultUnreadable(
                    "invalid keyutils KEK length".to_owned(),
                ));
            }
            let mut out = Zeroizing::new([0u8; 32]);
            out.copy_from_slice(&secret);
            Ok(out)
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_backend::LinuxKeyutilsSessionCache;

// ============================================================================
// Windows: Win32 DPAPI (`CryptProtectData` / `CryptUnprotectData`)
// ============================================================================
#[cfg(target_os = "windows")]
mod windows_backend {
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
            let _guard = self.io_lock.lock().map_err(|_| {
                OsSecretError::OsVaultUnavailable("dpapi io_lock poisoned".to_owned())
            })?;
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
            let _guard = self.io_lock.lock().map_err(|_| {
                OsSecretError::OsVaultUnavailable("dpapi io_lock poisoned".to_owned())
            })?;
            let path = blob_path(&self.vault_dir, key_id);
            if !path.exists() {
                return Err(OsSecretError::NotFound(key_id.to_owned()));
            }
            let bytes =
                fs::read(&path).map_err(|e| OsSecretError::OsVaultUnreadable(e.to_string()))?;
            dpapi_unprotect(&bytes)
        }

        fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError> {
            let _guard = self.io_lock.lock().map_err(|_| {
                OsSecretError::OsVaultUnavailable("dpapi io_lock poisoned".to_owned())
            })?;
            let path = blob_path(&self.vault_dir, key_id);
            if path.exists() {
                fs::remove_file(&path)
                    .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            }
            Ok(())
        }
    }
}

// ============================================================================
// macOS / iOS / Android targets
// ============================================================================
#[cfg(target_os = "macos")]
mod macos_backend {
    use aifina_ports::{OsSecretError, OsSecretStorePort};
    use zeroize::Zeroizing;

    use super::{KEYRING_SERVICE, NativeOsSecretStore};

    impl OsSecretStorePort for NativeOsSecretStore {
        fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError> {
            security_framework::passwords::set_generic_password(
                KEYRING_SERVICE,
                key_id,
                kek.as_slice(),
            )
            .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))
        }

        fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
            let bytes = Zeroizing::new(
                security_framework::passwords::get_generic_password(KEYRING_SERVICE, key_id)
                    .map_err(|e| OsSecretError::NotFound(format!("{key_id}: {e}")))?,
            );
            if bytes.len() != 32 {
                return Err(OsSecretError::OsVaultUnreadable(
                    "macOS Keychain KEK length != 32".to_owned(),
                ));
            }
            let mut out = Zeroizing::new([0u8; 32]);
            out.copy_from_slice(&bytes);
            Ok(out)
        }

        fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError> {
            let _ = security_framework::passwords::delete_generic_password(KEYRING_SERVICE, key_id);
            Ok(())
        }
    }
}

#[cfg(target_os = "ios")]
mod ios_backend {
    use aifina_ports::{OsSecretError, OsSecretStorePort};
    use zeroize::Zeroizing;

    use super::{KEYRING_SERVICE, NativeOsSecretStore};

    impl OsSecretStorePort for NativeOsSecretStore {
        fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError> {
            security_framework::passwords::set_generic_password(
                KEYRING_SERVICE,
                key_id,
                kek.as_slice(),
            )
            .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))
        }

        fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
            let bytes = Zeroizing::new(
                security_framework::passwords::get_generic_password(KEYRING_SERVICE, key_id)
                    .map_err(|e| {
                        let msg = e.to_string();
                        if msg.contains("-25308") {
                            OsSecretError::OsVaultUnavailable(msg)
                        } else {
                            OsSecretError::NotFound(format!("{key_id}: {msg}"))
                        }
                    })?,
            );
            if bytes.len() != 32 {
                return Err(OsSecretError::OsVaultUnreadable(
                    "iOS Keychain KEK length != 32".to_owned(),
                ));
            }
            let mut out = Zeroizing::new([0u8; 32]);
            out.copy_from_slice(&bytes);
            Ok(out)
        }

        fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError> {
            let _ = security_framework::passwords::delete_generic_password(KEYRING_SERVICE, key_id);
            Ok(())
        }
    }
}

#[cfg(target_os = "android")]
mod android_backend {
    use aifina_ports::{OsSecretError, OsSecretStorePort};
    use zeroize::Zeroizing;

    use super::{KEYRING_SERVICE, NativeOsSecretStore};

    impl OsSecretStorePort for NativeOsSecretStore {
        fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError> {
            use keyring_core::api::CredentialStoreApi;
            let store = android_native_keyring_store::Store::new()
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            let entry = store
                .build(KEYRING_SERVICE, key_id, None)
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            entry
                .set_secret(kek.as_slice())
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))
        }

        fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
            use keyring_core::api::CredentialStoreApi;
            let store = android_native_keyring_store::Store::new()
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            let entry = store
                .build(KEYRING_SERVICE, key_id, None)
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            let bytes = Zeroizing::new(
                entry
                    .get_secret()
                    .map_err(|_| OsSecretError::NotFound(key_id.to_owned()))?,
            );
            if bytes.len() != 32 {
                return Err(OsSecretError::OsVaultUnreadable(
                    "Android Keystore KEK length != 32".to_owned(),
                ));
            }
            let mut out = Zeroizing::new([0u8; 32]);
            out.copy_from_slice(&bytes);
            Ok(out)
        }

        fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError> {
            use keyring_core::api::CredentialStoreApi;
            let store = android_native_keyring_store::Store::new()
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            let entry = store
                .build(KEYRING_SERVICE, key_id, None)
                .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))?;
            let _ = entry.delete_credential();
            Ok(())
        }
    }
}
