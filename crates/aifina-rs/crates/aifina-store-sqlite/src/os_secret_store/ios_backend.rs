use aifina_ports::{OsSecretError, OsSecretStorePort};
use zeroize::Zeroizing;

use super::{KEYRING_SERVICE, NativeOsSecretStore};

impl OsSecretStorePort for NativeOsSecretStore {
    fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError> {
        security_framework::passwords::set_generic_password(KEYRING_SERVICE, key_id, kek.as_slice())
            .map_err(|e| OsSecretError::OsVaultUnavailable(e.to_string()))
    }

    fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
        let bytes = Zeroizing::new(
            security_framework::passwords::get_generic_password(KEYRING_SERVICE, key_id).map_err(
                |e| {
                    let msg = e.to_string();
                    if msg.contains("-25308") {
                        OsSecretError::OsVaultUnavailable(msg)
                    } else {
                        OsSecretError::NotFound(format!("{key_id}: {msg}"))
                    }
                },
            )?,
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
