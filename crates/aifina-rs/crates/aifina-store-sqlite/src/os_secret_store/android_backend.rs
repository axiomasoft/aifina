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
