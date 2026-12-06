//! Cross-platform OS keyring port (`SLOT_1_OS_VAULT`, `v2/05 §2.1`).
//!
//! Pure Layer 0 contract (`#![forbid(unsafe_code)]`, 0 I/O, 0 runtime deps).
//! Implementations live in `crates/aifina-store-sqlite/src/os_secret_store.rs`.

use thiserror::Error;
use zeroize::Zeroizing;

/// Errors returned by [`OsSecretStorePort`] operations across all 5 target OSes.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OsSecretError {
    /// OS vault / secret service is unavailable (e.g. D-Bus timeout > 1500 ms on headless Linux,
    /// iOS device locked `-25308`). Caller MUST fall back to `SLOT_2_MASTER_PASSWORD`.
    #[error("os vault unavailable (fallback to SLOT_2_MASTER_PASSWORD): {0}")]
    OsVaultUnavailable(String),

    /// OS vault blob exists but cannot be decrypted (e.g. Windows AD password reset invalidating
    /// DPAPI master key). Caller MUST unlock via `SLOT_2_MASTER_PASSWORD` and rebind `SLOT_1`.
    #[error("os vault unreadable (rebind via SLOT_2_MASTER_PASSWORD): {0}")]
    OsVaultUnreadable(String),

    /// No secret stored under the requested `key_id`.
    #[error("secret not found for key `{0}`")]
    NotFound(String),
}

/// Synchronous, dyn-compatible port for storing the 256-bit `SLOT_1_OS_VAULT` KEK.
///
/// Async callers MUST invoke these methods inside `tokio::task::spawn_blocking`.
/// Async OS backends (such as Linux `oo7` over D-Bus) run a private `current_thread` runtime
/// inside the blocking thread with a hard `1500 ms` timeout.
pub trait OsSecretStorePort: Send + Sync {
    /// Persists a 32-byte KEK under `key_id` in the OS secret vault.
    fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError>;

    /// Retrieves a 32-byte KEK for `key_id` wrapped in [`Zeroizing`].
    fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError>;

    /// Deletes the KEK entry for `key_id` if present.
    fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError>;
}
