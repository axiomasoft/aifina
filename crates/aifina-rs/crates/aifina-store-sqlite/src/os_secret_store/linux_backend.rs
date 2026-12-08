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
            .map_err(|e| OsSecretError::OsVaultUnavailable(format!("tokio rt init failed: {e}")))?;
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
                OsSecretError::OsVaultUnavailable(format!("oo7 helper thread spawn failed: {e}"))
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
