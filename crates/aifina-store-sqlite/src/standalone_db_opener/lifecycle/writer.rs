use super::*;

/// Owned write transaction opened via `BEGIN IMMEDIATE` with automatic `ROLLBACK` on drop.
pub struct LocalImmediateTx {
    pub(in crate::standalone_db_opener) bootstrap_org: Option<Arc<OrgId>>,
    pub(super) guard: Option<OwnedMutexGuard<Option<GuardedWriterConn>>>,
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
        let _ = crate::tenant_isolation::clear_tenant_context(conn);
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
        {
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK;");
            }
            let _ = crate::tenant_isolation::clear_tenant_context(conn);
        }
    }
}
