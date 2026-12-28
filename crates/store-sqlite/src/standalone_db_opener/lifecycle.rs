use super::*;
use aifina_core::OrgId;

type GuardedWriterConn = (Connection, Option<StorageSafetyGuard>);

/// Managed SQLite + WAL lifecycle host supporting concurrent RO readers, serialized
/// `BEGIN IMMEDIATE` writers, Desktop `shutdown_graceful`, and Mobile `suspend_storage` (`0xdead10cc`).
pub struct SqliteLifecycleHost {
    db_path: PathBuf,
    bootstrap_org: Option<Arc<OrgId>>,
    writer_retry: WriterRetryPolicy,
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
            bootstrap_org: None,
            writer_retry: WriterRetryPolicy::default(),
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
            bootstrap_org: None,
            writer_retry: WriterRetryPolicy::default(),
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

    /// Bind first-run writes to the organization authenticated by the unlocked keystore.
    /// Hosts without this binding always require a matching catalog row.
    #[must_use]
    pub fn with_bootstrap_org(mut self, org: OrgId) -> Self {
        self.bootstrap_org = Some(Arc::new(org));
        self
    }

    /// Choose a validated contention schedule before sharing this host.
    #[must_use]
    pub fn with_writer_retry(mut self, policy: WriterRetryPolicy) -> Self {
        self.writer_retry = policy;
        self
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

    /// Executes an idempotent DDL initialization batch synchronously immediately after open.
    pub fn exec_init_batch_sync(&self, sql: &str) -> Result<(), SqliteOpenError> {
        let guard = self
            .writer
            .try_lock()
            .map_err(|_| SqliteOpenError::Backend("writer lock busy during init".to_owned()))?;
        let Some((conn, _)) = guard.as_ref() else {
            return Err(SqliteOpenError::Unavailable);
        };
        conn.execute_batch(sql)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))
    }

    /// Opens an immediate write transaction (`BEGIN IMMEDIATE`) with bounded retry on
    /// `SQLITE_BUSY` / `SQLITE_BUSY_SNAPSHOT (517)`.
    pub async fn begin_immediate_write(&self) -> Result<LocalImmediateTx, SqliteOpenError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(SqliteOpenError::Unavailable);
        }
        let bootstrap_org = self.bootstrap_org.clone();
        let mut delays = self.writer_retry.delays();
        let guard = Arc::clone(&self.writer).lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let Some((conn, _)) = guard.as_ref() else {
                return Err(SqliteOpenError::Unavailable);
            };
            loop {
                match conn.execute_batch("BEGIN IMMEDIATE;") {
                    Ok(()) => {
                        return Ok(LocalImmediateTx {
                            guard: Some(guard),
                            bootstrap_org,
                        });
                    }
                    Err(e @ rusqlite::Error::SqliteFailure(err, _))
                        if err.code == ErrorCode::DatabaseBusy
                            || err.extended_code == rusqlite::ffi::SQLITE_BUSY_SNAPSHOT =>
                    {
                        if let Some(delay) = delays.next() {
                            std::thread::sleep(delay);
                        } else if err.extended_code == rusqlite::ffi::SQLITE_BUSY_SNAPSHOT {
                            return Err(SqliteOpenError::BusySnapshotExhausted);
                        } else {
                            return Err(SqliteOpenError::Backend(e.to_string()));
                        }
                    }
                    Err(e) => return Err(SqliteOpenError::Backend(e.to_string())),
                }
            }
        })
        .await
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
    }

    /// Bind the native tenant and execute the read in the very same SQLite snapshot.
    /// The empty-catalog rule is identical to the one on the immediate writer.
    pub async fn with_tenant_reader<T: Send + 'static>(
        &self,
        ctx: &aifina_core::TenantCtx,
        map_backend: impl FnOnce(SqliteOpenError) -> aifina_core::ProblemDetails,
        read: impl FnOnce(&Connection, &aifina_core::TenantCtx) -> Result<T, aifina_core::ProblemDetails>
        + Send
        + 'static,
    ) -> Result<T, aifina_core::ProblemDetails> {
        let bootstrap = self.bootstrap_org.clone();
        let ctx = ctx.clone();
        self.with_reader(move |conn| {
            let backend = |error: rusqlite::Error| SqliteOpenError::Backend(error.to_string());
            let tx = conn.unchecked_transaction().map_err(backend)?;
            let result = dual_db_sql::verify_binding(&tx, &ctx, bootstrap.as_deref())
                .and_then(|()| read(&tx, &ctx));
            crate::tenant_isolation::clear_tenant_context(&tx).map_err(backend)?;
            if result.is_ok() {
                tx.commit().map_err(backend)?;
            }
            Ok(result)
        })
        .await
        .map_err(map_backend)?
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

mod writer;
pub use writer::LocalImmediateTx;
