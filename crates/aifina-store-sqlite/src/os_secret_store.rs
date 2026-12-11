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
mod linux_backend;

#[cfg(target_os = "linux")]
pub use linux_backend::LinuxKeyutilsSessionCache;

// ============================================================================
// Windows: Win32 DPAPI (`CryptProtectData` / `CryptUnprotectData`)
// ============================================================================
#[cfg(target_os = "windows")]
mod windows_backend;

// ============================================================================
// macOS / iOS / Android targets
// ============================================================================
#[cfg(target_os = "macos")]
mod macos_backend;

#[cfg(target_os = "ios")]
mod ios_backend;

#[cfg(target_os = "android")]
mod android_backend;
