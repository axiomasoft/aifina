//! Hardened `sqlite3mc 2.8.0` connection opener facade over
//! [`erp_sdk_store_sqlite::standalone_db_opener`], attaching AiFina's journal ceiling guard
//! and settlement connection authorizer on every opened connection.

#![deny(unsafe_code)]

pub(crate) mod dual_db_sql;
mod lifecycle;
mod writer_retry;
pub use lifecycle::LocalImmediateTx;
pub use lifecycle::SqliteLifecycleHost;
pub use writer_retry::WriterRetryPolicy;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::storage_safety_gate::{StorageSafetyGate, StorageSafetyGuard};
pub use erp_sdk_store_sqlite::standalone_db_opener::{
    DeviceProfile, SqliteOpenError, SyncProfile, WalShutdownReport,
    checkpoint_wal_truncate_with_lock, parse_sqlite_version_triple, verify_foreign_keys_barrier,
};

fn apply_aifina_connection_guards(conn: &mut Connection) -> Result<(), SqliteOpenError> {
    crate::tenant_isolation::register_context_udfs(
        conn,
        crate::tenant_isolation::SqliteSecurityContext::default(),
    )
    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    crate::adapters::journal::protect_ceiling(conn)?;
    crate::adapters::settlement::install_connection_authorizer(conn)?;
    Ok(())
}

/// Opens a hardened `sqlite3mc 2.8.0` connection strictly enforcing `StorageSafetyGate`,
/// `sqlite3_key_v2`, all 3 fail-closed barriers, and AiFina journal/settlement guards.
pub fn open_hardened_connection(
    path: &Path,
    dek: &Zeroizing<[u8; 32]>,
    read_only: bool,
    sync_profile: SyncProfile,
    device_profile: DeviceProfile,
) -> Result<(Connection, Option<StorageSafetyGuard>), SqliteOpenError> {
    let guard =
        StorageSafetyGate::check(path, !read_only).map_err(crate::desktop_storage::open_error)?;
    let conn =
        erp_sdk_store_sqlite::standalone_db_opener::open_hardened_connection_unlocked_with_hook(
            guard.canonical_db_path(),
            dek,
            read_only,
            sync_profile,
            device_profile,
            apply_aifina_connection_guards,
        )?;
    Ok((conn, (!read_only).then_some(guard)))
}
