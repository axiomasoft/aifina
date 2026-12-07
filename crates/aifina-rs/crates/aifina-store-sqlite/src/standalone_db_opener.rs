//! Hardened `sqlite3mc 2.7.1` connection opener (`rusqlite =0.43.0` + `libsqlite3-sys` patch)
//! and WAL lifecycle host (`LocalImmediateTx`, `shutdown_graceful`, `suspend_storage` `0xdead10cc`).
//!
//! Strict fail-closed invariants:
//! 1. [`StorageSafetyGate::check`] is executed STRICTLY BEFORE `Connection::open_with_flags`.
//! 2. The 256-bit `DEK` is passed as `raw:hex:<64_hex>` directly via `libsqlite3_sys::sqlite3_key_v2`
//!    (closing `rusqlite #1923/#1924`; never via pragma key update) and immediately zeroized.
//! 3. Three mandatory fail-closed barriers run before returning a connection:
//!    - Barrier 1: `PRAGMA cipher;` == `"chacha20"` + `SELECT json_valid('{"ok":true}', 1);` == `1`
//!      + `sqlite_version() >= (3, 54, 0)`
//!    - Barrier 2: `SELECT count(*) FROM sqlite_master;` (page-1 Poly1305 MAC verification)
//!    - Barrier 3: `SELECT foreign_keys FROM pragma_foreign_keys;` == `1` (`fin_entry_seal` safety)

#![deny(unsafe_code)]

use std::ffi::{CString, c_int};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::storage_safety_gate::{StorageSafetyGate, StorageSafetyGuard, canonicalize_db_path};

/// SQLite `PRAGMA synchronous` durability profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncProfile {
    /// Standard WAL durability (`PRAGMA synchronous = NORMAL`).
    Normal,
    /// Strict power-loss durability (`PRAGMA synchronous = FULL`).
    StrictPowerLoss,
}

/// Target device cache sizing profile (`v2/05 §1.2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceProfile {
    /// Desktop workstation (`cache_size = -64000`, 64 MiB).
    Desktop,
    /// Mobile device (`cache_size = -16000`, 16 MiB).
    Mobile,
}

/// WAL checkpoint & connection-drain diagnostics returned by [`SqliteLifecycleHost::suspend_or_shutdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalShutdownReport {
    /// `busy` count returned by `PRAGMA wal_checkpoint(TRUNCATE);` (must be `0`).
    pub busy: i64,
    /// Total WAL frames logged.
    pub log: i64,
    /// Total WAL frames checkpointed (must equal `log`).
    pub checkpointed: i64,
    /// Open SQLite connections remaining after drain (must be `0`).
    pub open_connections: usize,
}

/// Errors returned when opening or operating on a hardened `sqlite3mc` connection.
#[derive(Debug, thiserror::Error)]
pub enum SqliteOpenError {
    /// `StorageSafetyGate` rejected the path (network FS, cloud sync folder, or `.aifina.lock`).
    #[error("aifina.infra.storage_unsafe_fs: {0}")]
    UnsafeFs(String),
    /// Invalid 32-byte / 64-hex DEK format.
    #[error("invalid 32-byte DEK format")]
    InvalidDek,
    /// `sqlite3mc 2.7.1` (`chacha20`), SQLite `>= 3.54.0`, or JSON1 strict mode not linked.
    #[error("aifina.infra.sqlite3mc_not_linked: {0}")]
    CodecNotLinked(String),
    /// Invalid DEK or corrupted page-1 Poly1305 MAC.
    #[error("aifina.auth.keystore_unlock_failed: {0}")]
    AuthFailed(String),
    /// Barrier 3 failed: `pragma_foreign_keys != 1`.
    #[error("aifina.infra.sqlite_foreign_keys_disabled")]
    ForeignKeysDisabled,
    /// Database host is shutting down or suspended.
    #[error("aifina.runtime.shutting_down: database shutting down or suspended")]
    Unavailable,
    /// `PRAGMA wal_checkpoint(TRUNCATE)` failed to checkpoint all frames cleanly.
    #[error("wal checkpoint incomplete: busy={busy}, log={log}, checkpointed={checkpointed}")]
    WalCheckpointIncomplete {
        /// Number of blocked checkpoint frames.
        busy: i64,
        /// Total WAL frames.
        log: i64,
        /// Checkpointed WAL frames.
        checkpointed: i64,
    },
    /// Exhausted bounded retry budget on `SQLITE_BUSY_SNAPSHOT (517)`.
    #[error("sqlite busy snapshot after bounded retries")]
    BusySnapshotExhausted,
    /// Underlying SQLite error.
    #[error("sqlite backend error: {0}")]
    Backend(String),
}

/// Validates and parses a 64-character hex DEK string (`^[0-9a-fA-F]{64}$`) into a zeroizing key.
pub fn parse_validated_hex_dek(hex_key: &str) -> Result<Zeroizing<[u8; 32]>, SqliteOpenError> {
    if hex_key.len() != 64 || !hex_key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(SqliteOpenError::InvalidDek);
    }
    let decoded = Zeroizing::new(hex::decode(hex_key).map_err(|_| SqliteOpenError::InvalidDek)?);
    if decoded.len() != 32 {
        return Err(SqliteOpenError::InvalidDek);
    }
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&decoded);
    Ok(out)
}

/// Parses a `major.minor.patch` version string (including prefixed strings such as
/// `"SQLite3 Multiple Ciphers 2.7.1"`) into a numeric triple.
#[must_use]
pub fn parse_sqlite_version_triple(ver: &str) -> (u32, u32, u32) {
    let token = ver
        .split_whitespace()
        .rev()
        .find(|tok| tok.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .unwrap_or(ver);
    let mut it = token.split('.').map(|part| {
        part.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<u32>()
            .unwrap_or(0)
    });
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

/// Verifies Barrier 3 (`SELECT foreign_keys FROM pragma_foreign_keys;` == `1`).
pub fn verify_foreign_keys_barrier(conn: &Connection) -> Result<(), SqliteOpenError> {
    let fk_enabled: i64 = conn
        .query_row("SELECT foreign_keys FROM pragma_foreign_keys;", [], |r| {
            r.get(0)
        })
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    if fk_enabled != 1 {
        return Err(SqliteOpenError::ForeignKeysDisabled);
    }
    Ok(())
}

fn open_hardened_connection_unlocked(
    path: &Path,
    dek: &Zeroizing<[u8; 32]>,
    read_only: bool,
    sync_profile: SyncProfile,
    device_profile: DeviceProfile,
) -> Result<Connection, SqliteOpenError> {
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI
    };
    let mut conn = Connection::open_with_flags(path, flags)
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;

    // Encode raw 32-byte DEK into `raw:hex:<64_lowercase_hex>` inside `Zeroizing<String>`.
    let mut raw_key = Zeroizing::new(String::with_capacity(8 + 64));
    raw_key.push_str("raw:hex:");
    for b in dek.iter() {
        use std::fmt::Write;
        let _ = write!(&mut *raw_key, "{b:02x}");
    }

    // Configure ChaCha20-Poly1305 codec BEFORE setting the key (strictly execute_batch).
    conn.execute_batch("PRAGMA cipher = 'chacha20'; PRAGMA legacy = 0;")
        .map_err(|e| SqliteOpenError::CodecNotLinked(e.to_string()))?;

    let db_name = CString::new("main").map_err(|_| SqliteOpenError::InvalidDek)?;
    let key_len = c_int::try_from(raw_key.len()).map_err(|_| SqliteOpenError::InvalidDek)?;

    // SAFETY: `conn.handle()` yields a valid `*mut sqlite3` owned by `conn`; `db_name` is
    // NUL-terminated; `raw_key` points to `key_len` initialized UTF-8 bytes.
    #[allow(unsafe_code)]
    let rc = unsafe {
        libsqlite3_sys::sqlite3_key_v2(
            conn.handle(),
            db_name.as_ptr(),
            raw_key.as_ptr().cast(),
            key_len,
        )
    };
    drop(raw_key);
    if rc != libsqlite3_sys::SQLITE_OK {
        return Err(SqliteOpenError::AuthFailed(format!(
            "sqlite3_key_v2 rc={rc}"
        )));
    }

    // BARRIER 1a: Confirm real sqlite3mc (`chacha20`) BEFORE touching page 1.
    let cipher: String = conn
        .query_row("PRAGMA cipher;", [], |r| r.get(0))
        .map_err(|e| SqliteOpenError::CodecNotLinked(e.to_string()))?;
    if cipher != "chacha20" {
        return Err(SqliteOpenError::CodecNotLinked(format!(
            "expected chacha20, got '{cipher}'"
        )));
    }

    // BARRIER 2: Verify page-1 Poly1305 MAC (or initialize encrypted page header for a new DB).
    // Runs before scalar SQL SELECTs so wrong DEK / SQLITE_NOTADB always reports `AuthFailed`.
    let _: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master;", [], |r| r.get(0))
        .map_err(|e| SqliteOpenError::AuthFailed(e.to_string()))?;

    // BARRIER 1b: Confirm SQLite >= 3.54.0 and JSON1 strict RFC 8259 text mode (flag 1).
    let sqlite_ver: String = conn
        .query_row("SELECT sqlite_version();", [], |r| r.get(0))
        .map_err(|e| SqliteOpenError::CodecNotLinked(e.to_string()))?;
    if parse_sqlite_version_triple(&sqlite_ver) < (3, 54, 0) {
        return Err(SqliteOpenError::CodecNotLinked(format!(
            "SQLite < 3.54.0 rejected (CVE-2026-119375): {sqlite_ver}"
        )));
    }
    let json_ok: i64 = conn
        .query_row("SELECT json_valid('{\"ok\":true}', 1);", [], |r| r.get(0))
        .map_err(|e| SqliteOpenError::CodecNotLinked(e.to_string()))?;
    if json_ok != 1 {
        return Err(SqliteOpenError::CodecNotLinked(
            "JSON1 strict validation (flag 1) failed".to_owned(),
        ));
    }

    // Hardening pragmas + WAL + BARRIER 3 (`foreign_keys == 1`).
    let sync_sql = match sync_profile {
        SyncProfile::Normal => "NORMAL",
        SyncProfile::StrictPowerLoss => "FULL",
    };
    let cache_kib = match device_profile {
        DeviceProfile::Desktop => -64_000,
        DeviceProfile::Mobile => -16_000,
    };
    let mut prologue = format!(
        "PRAGMA trusted_schema = OFF;
         PRAGMA cell_size_check = ON;
         PRAGMA memory_security = 1;
         PRAGMA secure_delete = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA foreign_keys = ON;
         PRAGMA recursive_triggers = ON;
         PRAGMA defer_foreign_keys = OFF;
         PRAGMA busy_timeout = 5000;
         PRAGMA cache_size = {cache_kib};"
    );
    if !read_only {
        prologue.push_str(&format!(
            "\nPRAGMA journal_mode = WAL;
             PRAGMA synchronous = {sync_sql};
             PRAGMA wal_autocheckpoint = 1000;
             PRAGMA locking_mode = NORMAL;"
        ));
    }
    conn.execute_batch(&prologue)
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;

    verify_foreign_keys_barrier(&conn)?;
    if !conn
        .query_row("PRAGMA recursive_triggers", [], |row| row.get::<_, bool>(0))
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
    {
        return Err(SqliteOpenError::Backend(
            "recursive triggers required".into(),
        ));
    }
    crate::adapters::journal::protect_ceiling(&mut conn)?;
    crate::adapters::settlement::install_connection_authorizer(&mut conn)?;

    Ok(conn)
}

/// Opens a hardened `sqlite3mc 2.7.1` connection strictly enforcing `StorageSafetyGate`,
/// `sqlite3_key_v2`, and all 3 fail-closed barriers before returning.
pub fn open_hardened_connection(
    path: &Path,
    dek: &Zeroizing<[u8; 32]>,
    read_only: bool,
    sync_profile: SyncProfile,
    device_profile: DeviceProfile,
) -> Result<(Connection, Option<StorageSafetyGuard>), SqliteOpenError> {
    // MANDATORY GATE: Execute StorageSafetyGate strictly BEFORE touching SQLite.
    let lock_guard = if read_only {
        let _ = StorageSafetyGate::check(path, false)
            .map_err(|e| SqliteOpenError::UnsafeFs(e.to_string()))?;
        None
    } else {
        Some(
            StorageSafetyGate::check(path, true)
                .map_err(|e| SqliteOpenError::UnsafeFs(e.to_string()))?,
        )
    };

    let conn =
        open_hardened_connection_unlocked(path, dek, read_only, sync_profile, device_profile)?;
    Ok((conn, lock_guard))
}

/// Runs `PRAGMA wal_checkpoint(TRUNCATE);` on an encrypted `sqlite3mc` database while the caller
/// continuously holds its exclusive [`StorageSafetyGuard`], guaranteeing a self-contained main
/// database file with zero remaining WAL frames without releasing `.aifina.lock`.
pub fn checkpoint_wal_truncate_with_lock(
    path: &Path,
    dek: &Zeroizing<[u8; 32]>,
    lock_guard: &StorageSafetyGuard,
) -> Result<WalShutdownReport, SqliteOpenError> {
    if !lock_guard.report().exclusive_lock_acquired {
        return Err(SqliteOpenError::UnsafeFs(
            "exclusive StorageSafetyGuard required for WAL truncate checkpoint".to_owned(),
        ));
    }
    let canonical =
        canonicalize_db_path(path).map_err(|e| SqliteOpenError::UnsafeFs(e.to_string()))?;
    if canonical != lock_guard.canonical_db_path() {
        return Err(SqliteOpenError::UnsafeFs(format!(
            "lock guard path '{}' does not match target '{}'",
            lock_guard.canonical_db_path().display(),
            canonical.display()
        )));
    }
    let conn = open_hardened_connection_unlocked(
        path,
        dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )?;
    let (busy, log, checkpointed): (i64, i64, i64) = conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    drop(conn);
    if busy != 0 || log != checkpointed {
        return Err(SqliteOpenError::WalCheckpointIncomplete {
            busy,
            log,
            checkpointed,
        });
    }
    Ok(WalShutdownReport {
        busy,
        log,
        checkpointed,
        open_connections: 0,
    })
}

type GuardedWriterConn = (Connection, Option<StorageSafetyGuard>);

/// Managed SQLite + WAL lifecycle host supporting concurrent RO readers, serialized
/// `BEGIN IMMEDIATE` writers, Desktop `shutdown_graceful`, and Mobile `suspend_storage` (`0xdead10cc`).
pub struct SqliteLifecycleHost {
    db_path: PathBuf,
    sync_profile: SyncProfile,
    device_profile: DeviceProfile,
    read_only_mode: bool,
    shutting_down: AtomicBool,
    open_connections: AtomicUsize,
    root_cancel: CancellationToken,
    lifecycle: Mutex<()>,
    writer: Arc<Mutex<Option<GuardedWriterConn>>>,
    readers: Arc<Mutex<Vec<Connection>>>,
}

impl SqliteLifecycleHost {
    /// Opens a new managed [`SqliteLifecycleHost`] with one writer connection and optional
    /// pre-opened read-only reader pool.
    pub fn open(
        db_path: impl Into<PathBuf>,
        dek: &Zeroizing<[u8; 32]>,
        sync_profile: SyncProfile,
        device_profile: DeviceProfile,
        reader_count: usize,
    ) -> Result<Self, SqliteOpenError> {
        let db_path = db_path.into();
        let existed_before = db_path.exists();
        let (writer_conn, lock_guard) =
            open_hardened_connection(&db_path, dek, false, sync_profile, device_profile)?;

        if existed_before
            && let Err(problem) =
                crate::licensing::verify_sqlite_licensing_pair_if_present(&writer_conn)
        {
            return Err(SqliteOpenError::Backend(problem.detail));
        }

        // Materialize a brand-new database file on disk before opening read-only connections;
        // never issue DDL writes when opening an already-existing database.
        if !existed_before {
            writer_conn
                .execute_batch(
                    "CREATE TABLE IF NOT EXISTS _aifina_bootstrap (id INTEGER PRIMARY KEY) STRICT;",
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
        }

        let mut reader_conns = Vec::with_capacity(reader_count);
        for _ in 0..reader_count {
            let (rc, _) =
                open_hardened_connection(&db_path, dek, true, sync_profile, device_profile)?;
            reader_conns.push(rc);
        }

        let open_total = 1 + reader_conns.len();
        Ok(Self {
            db_path,
            sync_profile,
            device_profile,
            read_only_mode: false,
            shutting_down: AtomicBool::new(false),
            open_connections: AtomicUsize::new(open_total),
            root_cancel: CancellationToken::new(),
            lifecycle: Mutex::new(()),
            writer: Arc::new(Mutex::new(Some((writer_conn, lock_guard)))),
            readers: Arc::new(Mutex::new(reader_conns)),
        })
    }

    /// Opens an existing encrypted database strictly in read-only mode (e.g. `CLONED_INSTANCE_READ_ONLY`)
    /// with zero writer connections and zero write transactions.
    pub fn open_read_only(
        db_path: impl Into<PathBuf>,
        dek: &Zeroizing<[u8; 32]>,
        sync_profile: SyncProfile,
        device_profile: DeviceProfile,
        reader_count: usize,
    ) -> Result<Self, SqliteOpenError> {
        let db_path = db_path.into();
        let count = reader_count.max(1);
        let mut reader_conns = Vec::with_capacity(count);
        for _ in 0..count {
            let (rc, _) =
                open_hardened_connection(&db_path, dek, true, sync_profile, device_profile)?;
            reader_conns.push(rc);
        }
        let open_total = reader_conns.len();
        Ok(Self {
            db_path,
            sync_profile,
            device_profile,
            read_only_mode: true,
            shutting_down: AtomicBool::new(false),
            open_connections: AtomicUsize::new(open_total),
            root_cancel: CancellationToken::new(),
            lifecycle: Mutex::new(()),
            writer: Arc::new(Mutex::new(None)),
            readers: Arc::new(Mutex::new(reader_conns)),
        })
    }

    /// Returns whether this host was opened strictly in read-only mode.
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        self.read_only_mode
    }

    /// Returns the managed database path.
    #[must_use]
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Opens an immediate write transaction (`BEGIN IMMEDIATE`) with bounded retry on
    /// `SQLITE_BUSY` / `SQLITE_BUSY_SNAPSHOT (517)`.
    pub async fn begin_immediate_write(&self) -> Result<LocalImmediateTx, SqliteOpenError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(SqliteOpenError::Unavailable);
        }
        let guard = Arc::clone(&self.writer).lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let Some((conn, _)) = guard.as_ref() else {
                return Err(SqliteOpenError::Unavailable);
            };
            let mut attempts = 0u8;
            loop {
                match conn.execute_batch("BEGIN IMMEDIATE;") {
                    Ok(()) => return Ok(LocalImmediateTx { guard: Some(guard) }),
                    Err(rusqlite::Error::SqliteFailure(err, _))
                        if (err.extended_code == 517 || err.code == ErrorCode::DatabaseBusy)
                            && attempts < 5 =>
                    {
                        attempts += 1;
                        std::thread::sleep(Duration::from_millis(4 * u64::from(attempts)));
                    }
                    Err(rusqlite::Error::SqliteFailure(err, _)) if err.extended_code == 517 => {
                        return Err(SqliteOpenError::BusySnapshotExhausted);
                    }
                    Err(e) => return Err(SqliteOpenError::Backend(e.to_string())),
                }
            }
        })
        .await
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
    }

    /// Runs a read-only closure against a pooled reader connection (or falls back to the writer
    /// connection if no dedicated readers were configured).
    pub async fn with_reader<T, F>(&self, op: F) -> Result<T, SqliteOpenError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, SqliteOpenError> + Send + 'static,
    {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(SqliteOpenError::Unavailable);
        }
        let maybe_reader = {
            let mut pool = self.readers.lock().await;
            pool.pop()
        };
        if let Some(conn) = maybe_reader {
            let readers = Arc::clone(&self.readers);
            let res = tokio::task::spawn_blocking(move || {
                let out = op(&conn);
                (conn, out)
            })
            .await
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            let (conn, out) = res;
            if self.shutting_down.load(Ordering::Acquire) {
                drop(conn);
                self.open_connections.fetch_sub(1, Ordering::AcqRel);
            } else {
                readers.lock().await.push(conn);
            }
            return out;
        }

        let guard = Arc::clone(&self.writer).lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let Some((conn, _)) = guard.as_ref() else {
                return Err(SqliteOpenError::Unavailable);
            };
            op(conn)
        })
        .await
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
    }

    /// Executes an exclusive non-transactional operation directly on the writer connection
    /// (for example `VACUUM INTO` online backup snapshot).
    pub async fn with_writer_connection<T, F>(&self, op: F) -> Result<T, SqliteOpenError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, SqliteOpenError> + Send + 'static,
    {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(SqliteOpenError::Unavailable);
        }
        let guard = Arc::clone(&self.writer).lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let Some((conn, _)) = guard.as_ref() else {
                return Err(SqliteOpenError::Unavailable);
            };
            op(conn)
        })
        .await
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
    }

    /// Desktop `shutdown_graceful` (`close_permanently = true`) or Mobile `suspend_storage`
    /// (`close_permanently = false`, `0xdead10cc` guard).
    ///
    /// Guarantees `open_connection_count() == 0` and `wal_checkpoint(TRUNCATE)` completes with
    /// `busy == 0 && log == checkpointed`.
    pub async fn suspend_or_shutdown(
        &self,
        close_permanently: bool,
    ) -> Result<WalShutdownReport, SqliteOpenError> {
        let _lc = self.lifecycle.lock().await;
        self.shutting_down.store(true, Ordering::Release);
        if close_permanently {
            self.root_cancel.cancel();
        }

        // 1. Close all RO reader connections first so WAL reader end-marks are cleared.
        {
            let mut r = self.readers.lock().await;
            let count = r.len();
            r.clear();
            self.open_connections.fetch_sub(count, Ordering::AcqRel);
        }

        // 2. Run `PRAGMA wal_checkpoint(TRUNCATE)` + `PRAGMA optimize` on writer and drop FD + lock.
        let mut report = WalShutdownReport {
            busy: 0,
            log: 0,
            checkpointed: 0,
            open_connections: 0,
        };
        let mut w = self.writer.lock().await;
        if let Some((conn, lock_guard)) = w.take() {
            self.open_connections.fetch_sub(1, Ordering::AcqRel);
            let res = tokio::task::spawn_blocking(move || {
                let (busy, log, checkpointed): (i64, i64, i64) = conn
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                if busy != 0 || log != checkpointed {
                    drop(conn);
                    drop(lock_guard);
                    return Err(SqliteOpenError::WalCheckpointIncomplete {
                        busy,
                        log,
                        checkpointed,
                    });
                }
                conn.execute_batch("PRAGMA optimize;")
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                drop(conn);
                drop(lock_guard);
                Ok((busy, log, checkpointed))
            })
            .await
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))??;
            report.busy = res.0;
            report.log = res.1;
            report.checkpointed = res.2;
        }
        report.open_connections = self.open_connections.load(Ordering::Acquire);
        Ok(report)
    }

    /// Reopens storage after a non-permanent [`Self::suspend_or_shutdown`] (`Mobile onResume`).
    pub async fn resume_storage(
        &self,
        dek: &Zeroizing<[u8; 32]>,
        reader_count: usize,
    ) -> Result<(), SqliteOpenError> {
        let _lc = self.lifecycle.lock().await;
        if self.root_cancel.is_cancelled() {
            return Err(SqliteOpenError::Unavailable);
        }
        if self.read_only_mode {
            if !self.readers.lock().await.is_empty() {
                self.shutting_down.store(false, Ordering::Release);
                return Ok(());
            }
            let db_path = self.db_path.clone();
            let dek_copy = Zeroizing::new(**dek);
            let sync_profile = self.sync_profile;
            let device_profile = self.device_profile;
            let count = reader_count.max(1);
            let reader_conns = tokio::task::spawn_blocking(move || {
                let mut readers = Vec::with_capacity(count);
                for _ in 0..count {
                    let (rc, _) = open_hardened_connection(
                        &db_path,
                        &dek_copy,
                        true,
                        sync_profile,
                        device_profile,
                    )?;
                    readers.push(rc);
                }
                Ok::<_, SqliteOpenError>(readers)
            })
            .await
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))??;
            let added = reader_conns.len();
            *self.readers.lock().await = reader_conns;
            self.open_connections.fetch_add(added, Ordering::AcqRel);
            self.shutting_down.store(false, Ordering::Release);
            return Ok(());
        }
        if self.writer.lock().await.is_some() {
            if let Some((ref conn, _)) = *self.writer.lock().await
                && let Err(problem) =
                    crate::licensing::verify_sqlite_licensing_pair_if_present(conn)
            {
                return Err(SqliteOpenError::Backend(problem.detail));
            }
            self.shutting_down.store(false, Ordering::Release);
            return Ok(());
        }
        let db_path = self.db_path.clone();
        let dek_copy = Zeroizing::new(**dek);
        let sync_profile = self.sync_profile;
        let device_profile = self.device_profile;
        let (conn, guard, reader_conns) = tokio::task::spawn_blocking(move || {
            let (conn, guard) =
                open_hardened_connection(&db_path, &dek_copy, false, sync_profile, device_profile)?;
            let mut readers = Vec::with_capacity(reader_count);
            for _ in 0..reader_count {
                let (rc, _) = open_hardened_connection(
                    &db_path,
                    &dek_copy,
                    true,
                    sync_profile,
                    device_profile,
                )?;
                readers.push(rc);
            }
            Ok::<_, SqliteOpenError>((conn, guard, readers))
        })
        .await
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))??;

        let added = 1 + reader_conns.len();
        *self.writer.lock().await = Some((conn, guard));
        *self.readers.lock().await = reader_conns;
        self.open_connections.fetch_add(added, Ordering::AcqRel);
        self.shutting_down.store(false, Ordering::Release);
        Ok(())
    }

    /// Returns the number of currently open SQLite connections tracked by this host.
    #[must_use]
    pub fn open_connection_count(&self) -> usize {
        self.open_connections.load(Ordering::Acquire)
    }
}

/// Owned write transaction opened via `BEGIN IMMEDIATE` with automatic `ROLLBACK` on drop.
pub struct LocalImmediateTx {
    guard: Option<OwnedMutexGuard<Option<GuardedWriterConn>>>,
}

impl LocalImmediateTx {
    /// Borrows the underlying SQLite writer [`Connection`].
    pub fn conn(&self) -> Result<&Connection, SqliteOpenError> {
        self.guard
            .as_ref()
            .and_then(|g| g.as_ref().map(|(c, _)| c))
            .ok_or(SqliteOpenError::Unavailable)
    }

    /// Commits the transaction; if `COMMIT` fails (e.g. deferred FK error), explicitly rolls back
    /// so the connection never remains wedged inside an open transaction.
    pub fn commit(mut self) -> Result<(), SqliteOpenError> {
        let guard = self.guard.take().ok_or(SqliteOpenError::Unavailable)?;
        let (conn, _) = guard.as_ref().ok_or(SqliteOpenError::Unavailable)?;
        conn.execute_batch("COMMIT;").map_err(|e| {
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK;");
            }
            SqliteOpenError::Backend(format!("commit/deferred FK failed: {e}"))
        })
    }
}

impl Drop for LocalImmediateTx {
    fn drop(&mut self) {
        if let Some(guard) = self.guard.take()
            && let Some((conn, _)) = guard.as_ref()
            && !conn.is_autocommit()
        {
            let _ = conn.execute_batch("ROLLBACK;");
        }
    }
}
