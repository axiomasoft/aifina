//! Inspect one closed encrypted standalone database using its original keystore.
use super::PASSWORD;
use aifina_store_sqlite::{
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use std::path::Path;
pub(super) fn with_encrypted_conn<R>(
    store_dir: &Path,
    f: impl FnOnce(&Connection) -> Result<R, String>,
) -> Result<R, String> {
    let ks = ThreeSlotKeystoreFile::read_from_file(&store_dir.join("standalone.aifina.keystore"))
        .map_err(|e| e.to_string())?;
    let bundle = ks
        .unlock_with_master_password(PASSWORD.as_bytes())
        .map_err(|e| e.to_string())?;
    let dek = bundle.dek_zeroizing();
    let (conn, _lock) = open_hardened_connection(
        &store_dir.join("standalone.aifina"),
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    f(&conn)
}
