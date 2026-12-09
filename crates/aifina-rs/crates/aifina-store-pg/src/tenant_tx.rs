//! `TenantTx` 1-RTT 8-GUC transaction prologue, `pg_advisory_xact_lock_shared` cutover
//! serialization, OLTP `statement_timeout <= 15000ms` cap, `axioma.assert_write_admission`
//! fencing, and post-commit WAL watermark capture (`DDL 00 §3.2`, `ADR-010`, `P2.2 §3.3`).

mod prologue;
pub use prologue::MAX_OLTP_STATEMENT_TIMEOUT_MS;
pub use prologue::MIN_OLTP_STATEMENT_TIMEOUT_MS;
pub use prologue::TenantPrologueCtx;
pub use prologue::TenantTxPrologue;
pub use prologue::canonicalize_active_persona;

use aifina_core::{PrefixedUlid, TenantCtx};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

tokio::task_local! {
    pub(crate) static DOCUMENT_PERIOD: Option<aifina_core::BusinessDate>;
    static AUTHZ_VALID_UNTIL_MS: Option<i64>;
}

/// Scopes an explicit `axioma.authz_valid_until` deadline (Unix epoch ms) for write `TenantTx`s.
pub async fn with_authz_valid_until_ms<F: std::future::Future>(
    valid_until_ms: Option<i64>,
    fut: F,
) -> F::Output {
    AUTHZ_VALID_UNTIL_MS.scope(valid_until_ms, fut).await
}

/// Returns the task-local `axioma.authz_valid_until` deadline (Unix epoch ms), if scoped.
#[must_use]
pub fn current_authz_valid_until_ms() -> Option<i64> {
    AUTHZ_VALID_UNTIL_MS.try_with(|v| *v).ok().flatten()
}

pub use crate::outbox::t07_safe_chunk_rows;
use crate::pool_factory::PgStoreError;
use crate::sync::delta_pull_and_outbox::{
    SyncChangelogDraft, append_sync_changelog, bump_tenant_sync_seq,
};

/// Active PostgreSQL transaction scoped by the 1-RTT 8-GUC prologue (`is_local = true`).
pub struct TenantTx<'a> {
    tx: Transaction<'a, Postgres>,
    prologue: TenantTxPrologue,
    pending_sync_changes: Vec<(SyncChangelogDraft, i64)>,
}

impl<'a> TenantTx<'a> {
    /// Opens a PostgreSQL transaction and executes the atomic **1-RTT** 8-GUC prologue strictly
    /// as the first statement after `BEGIN`:
    ///
    /// - Rejects invalid IDs, persona, direction scope, or `placement_epoch < 1` BEFORE pool checkout.
    /// - Sets all 8 `axioma.*` GUCs via `set_config(..., true)` (0 session-level `SET`).
    /// - Sets local OLTP `statement_timeout <= 15_000ms` via `set_config('statement_timeout', $10, true)`
    ///   in the **same 1 RTT**.
    /// - Acquires `pg_advisory_xact_lock_shared(hashtextextended('org:' || $2, 0))` when `$9 = true`.
    /// - Does **not** call `axioma.assert_write_admission` inside Stmt 1 so write-admission checks
    ///   (via [`Self::assert_write_admission`] or P2.3 statement triggers) take a fresh `READ COMMITTED`
    ///   snapshot strictly AFTER lock acquisition.
    pub async fn begin(pool: &'a PgPool, prologue: TenantTxPrologue) -> Result<Self, PgStoreError> {
        let take_shared_org_lock = prologue.is_write;
        Self::begin_with_org_lock(pool, prologue, take_shared_org_lock).await
    }

    /// The migration coordinator's SQL function acquires the exclusive organization lock
    /// before touching any rows. Taking a shared lock in the prologue would require an upgrade.
    pub(crate) async fn begin_migration_control(
        pool: &'a PgPool,
        ctx: TenantPrologueCtx,
    ) -> Result<Self, PgStoreError> {
        Self::begin_with_org_lock(pool, TenantTxPrologue::write(ctx), false).await
    }

    async fn begin_with_org_lock(
        pool: &'a PgPool,
        prologue: TenantTxPrologue,
        take_shared_org_lock: bool,
    ) -> Result<Self, PgStoreError> {
        prologue.validate()?;

        let mut tx = if prologue.is_write {
            pool.begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?
        } else {
            pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?
        };

        if let Err(err) = apply_1rtt_8guc_prologue(&mut tx, &prologue, take_shared_org_lock).await {
            let _ = tx.rollback().await;
            return Err(err);
        }

        Ok(Self {
            tx,
            prologue,
            pending_sync_changes: Vec::new(),
        })
    }

    /// Stages a canonical delta entry to be atomically published into `sync_entity_changelog`
    /// under a freshly bumped `sys_tenant_sync_seq` as the final step of [`Self::commit`].
    pub fn stage_sync_change(&mut self, draft: SyncChangelogDraft, updated_at_ms: i64) {
        self.pending_sync_changes.push((draft, updated_at_ms));
    }

    /// Executes `axioma.assert_write_admission(org_id)` as a separate statement AFTER the 1-RTT
    /// prologue so its `READ COMMITTED` snapshot strictly follows shared `org:` lock acquisition.
    pub async fn assert_write_admission(&mut self) -> Result<(), PgStoreError> {
        sqlx::query("SELECT axioma.assert_write_admission($1)")
            .bind(&self.prologue.ctx.org_id)
            .execute(&mut *self.tx)
            .await
            .map_err(|e| map_sqlx_error(e, &self.prologue.ctx.org_id))?;
        Ok(())
    }

    /// Mutable access to the underlying `PgConnection` inside this transaction.
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    /// Organization ID bound to this transaction.
    #[must_use]
    pub fn org_id(&self) -> &str {
        &self.prologue.ctx.org_id
    }

    /// Returns the validated [`TenantTxPrologue`] bound to this transaction.
    #[must_use]
    pub const fn prologue(&self) -> &TenantTxPrologue {
        &self.prologue
    }

    /// Returns whether this transaction was opened for write.
    #[must_use]
    pub const fn is_write(&self) -> bool {
        self.prologue.is_write
    }

    /// Commits the transaction atomically, bumping `sys_tenant_sync_seq` and publishing any
    /// staged delta changelog entries as the final step strictly before `COMMIT`.
    pub async fn commit(mut self) -> Result<(), PgStoreError> {
        let org_id = self.prologue.ctx.org_id.clone();
        if self.prologue.is_write && !self.pending_sync_changes.is_empty() {
            let sync_tables_installed: bool = sqlx::query_scalar(
                "SELECT to_regclass('public.sys_tenant_sync_seq') IS NOT NULL
                    AND to_regclass('public.sync_entity_changelog') IS NOT NULL",
            )
            .fetch_one(&mut *self.tx)
            .await
            .map_err(|e| map_sqlx_error(e, &org_id))?;

            if sync_tables_installed {
                let seq = bump_tenant_sync_seq(&mut self.tx, &org_id)
                    .await
                    .map_err(|e| map_sqlx_error(e, &org_id))?;
                for (draft, ts_ms) in &self.pending_sync_changes {
                    append_sync_changelog(
                        &mut self.tx,
                        &org_id,
                        &draft.entity_table,
                        &draft.id,
                        seq,
                        &draft.op_kind,
                        draft.row_version,
                        &draft.payload_jcs,
                        *ts_ms,
                    )
                    .await
                    .map_err(|e| map_sqlx_error(e, &org_id))?;
                }
            }
        }
        self.tx
            .commit()
            .await
            .map_err(|e| map_sqlx_error(e, &org_id))
    }

    /// Explicitly rolls back the transaction.
    pub async fn rollback(self) -> Result<(), PgStoreError> {
        self.tx
            .rollback()
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))
    }

    /// Executes `pg_sleep(duration_ms / 1000.0)` inside this open PostgreSQL transaction
    /// (for concurrency/noisy-neighbor, timeout-rollback, and fencing tests).
    pub async fn sleep_ms_in_tx(&mut self, duration_ms: u32) -> Result<(), PgStoreError> {
        sqlx::query("SELECT pg_sleep($1::bigint / 1000.0)")
            .bind(i64::from(duration_ms))
            .execute(&mut *self.tx)
            .await
            .map_err(|e| map_sqlx_error(e, &self.prologue.ctx.org_id))?;
        Ok(())
    }

    /// Tightens transaction-local `axioma.authz_valid_until` (Unix epoch ms) enforced by
    /// PostgreSQL deferred commit guard `public.fn_guard_authz_valid_until()`.
    pub async fn set_authz_valid_until_ms(
        &mut self,
        valid_until_ms: i64,
    ) -> Result<(), PgStoreError> {
        sqlx::query("SELECT set_config('axioma.authz_valid_until', $1, true)")
            .bind(valid_until_ms.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(|e| map_sqlx_error(e, &self.prologue.ctx.org_id))?;
        Ok(())
    }
}

/// Value of the transaction-local `axioma.authz_valid_until` GUC (Unix epoch ms) for a prologue.
///
/// Writes may not commit later than one OLTP timeout after they began, and never later than an
/// explicit authorization deadline scoped by the caller. Reads set no deadline (empty value).
fn authz_valid_until_setting(
    is_write: bool,
    now_ms: i64,
    timeout_ms: u32,
    explicit_until_ms: Option<i64>,
) -> String {
    if !is_write {
        return String::new();
    }
    let default_until = now_ms.saturating_add(i64::from(timeout_ms));
    explicit_until_ms
        .map_or(default_until, |explicit| explicit.min(default_until))
        .to_string()
}

/// Applies the atomic 1-RTT 8-GUC prologue (`is_local = true`), local OLTP `statement_timeout`
/// (`<= 15_000 ms`), and conditional shared `org:` transaction lock (`$9::boolean`) on an
/// already-started transaction.
pub(crate) async fn apply_1rtt_8guc_prologue(
    conn: &mut PgConnection,
    prologue: &TenantTxPrologue,
    take_shared_org_lock: bool,
) -> Result<(), PgStoreError> {
    let ctx = &prologue.ctx;
    let timeout_ms = prologue.effective_statement_timeout_ms();
    let read_sens_str = if ctx.read_sensitive { "true" } else { "false" };
    let sandbox_str = if ctx.sandbox { "true" } else { "false" };
    let epoch_str = ctx.placement_epoch.to_string();
    let timeout_str = format!("{timeout_ms}ms");
    let authz_valid_until_str = authz_valid_until_setting(
        prologue.is_write,
        jiff::Timestamp::now().as_millisecond(),
        timeout_ms,
        current_authz_valid_until_ms(),
    );

    // Single 1-RTT parameterized SELECT strictly as the first statement after BEGIN:
    //   $1..$8 = 8 canonical axioma.* local GUCs
    //   $9     = acquire the shared org lock for regular writers
    //   $10    = local OLTP statement_timeout <= 15000ms (takes effect on subsequent statements)
    //   $11    = local axioma.authz_valid_until (Unix ms) checked at COMMIT by deferred trigger
    // `axioma.assert_write_admission` is intentionally NOT called inside this statement so its
    // READ COMMITTED snapshot is taken strictly AFTER shared lock acquisition (`P2.2 §3.3`).
    sqlx::query(
        "SELECT
            set_config('statement_timeout',            $10, true),
            set_config('axioma.tenant_id',             $1, true),
            set_config('axioma.org_id',                $2, true),
            set_config('axioma.actor_id',              $3, true),
            set_config('axioma.active_persona',        $4, true),
            set_config('axioma.visible_direction_ids', $5, true),
            set_config('axioma.read_sensitive',        $6, true),
            set_config('axioma.sandbox',               $7, true),
            set_config('axioma.placement_epoch',       $8, true),
            set_config('axioma.authz_valid_until',     $11, true),
            CASE WHEN $9::boolean THEN pg_advisory_xact_lock_shared(hashtextextended('org:' || $2, 0)) END",
    )
    .bind(&ctx.tenant_id)
    .bind(&ctx.org_id)
    .bind(&ctx.actor_id)
    .bind(&ctx.active_persona)
    .bind(&ctx.visible_direction_ids)
    .bind(read_sens_str)
    .bind(sandbox_str)
    .bind(epoch_str)
    .bind(take_shared_org_lock)
    .bind(timeout_str)
    .bind(authz_valid_until_str)
    .execute(&mut *conn)
    .await
    .map_err(|e| map_sqlx_error(e, &ctx.org_id))?;

    Ok(())
}

/// Opens a write transaction with 1-RTT 8-GUC prologue (`$9 = true`, shared `org:` lock) followed
/// by a separate `axioma.assert_write_admission(org_id)` check whose snapshot follows lock acquisition.
///
/// On `SQLSTATE 55000` (`AXIOMA_PLACEMENT_FENCED`), rolls back immediately and returns
/// [`PgStoreError::PlacementFenced`].
pub async fn begin_write_tx<'a>(
    pool: &'a PgPool,
    ctx: &TenantPrologueCtx,
) -> Result<TenantTx<'a>, PgStoreError> {
    begin_write_tx_with_timeout(pool, ctx, MAX_OLTP_STATEMENT_TIMEOUT_MS).await
}

/// Opens a fenced write transaction with an explicit OLTP `statement_timeout_ms` (clamped `<= 15_000 ms`).
pub async fn begin_write_tx_with_timeout<'a>(
    pool: &'a PgPool,
    ctx: &TenantPrologueCtx,
    statement_timeout_ms: u32,
) -> Result<TenantTx<'a>, PgStoreError> {
    let prologue =
        TenantTxPrologue::write(ctx.clone()).with_statement_timeout_ms(statement_timeout_ms);
    let mut tenant_tx = TenantTx::begin(pool, prologue).await?;
    if let Ok(Some(period)) = DOCUMENT_PERIOD.try_with(|day| *day) {
        use aifina_store_sqlite::adapters::hitl::lock_periods;
        let mut db = crate::adapters::tax::transaction::Transaction(tenant_tx.conn());
        lock_periods(&mut db, &ctx.org_id, period, true)
            .await
            .map_err(PgStoreError::Metadata)?;
    }
    if let Err(err) = tenant_tx.assert_write_admission().await {
        let _ = tenant_tx.rollback().await;
        return Err(err);
    }
    Ok(tenant_tx)
}

/// Opens a read-only transaction (`BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY`) with 1-RTT
/// 8-GUC prologue (`$9 = false`).
pub async fn begin_read_tx<'a>(
    pool: &'a PgPool,
    ctx: &TenantPrologueCtx,
) -> Result<TenantTx<'a>, PgStoreError> {
    begin_read_tx_with_timeout(pool, ctx, MAX_OLTP_STATEMENT_TIMEOUT_MS).await
}

/// Opens a read-only transaction with an explicit OLTP `statement_timeout_ms` (clamped `<= 15_000 ms`).
pub async fn begin_read_tx_with_timeout<'a>(
    pool: &'a PgPool,
    ctx: &TenantPrologueCtx,
    statement_timeout_ms: u32,
) -> Result<TenantTx<'a>, PgStoreError> {
    let prologue =
        TenantTxPrologue::read(ctx.clone()).with_statement_timeout_ms(statement_timeout_ms);
    TenantTx::begin(pool, prologue).await
}

/// Applies the 1-RTT 8-GUC prologue on an already-checked-out connection entering
/// `BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY` (used after `WAIT FOR LSN` on a standby).
pub async fn begin_read_tx_on_conn<'c>(
    conn: &'c mut PgConnection,
    ctx: &TenantPrologueCtx,
) -> Result<TenantTx<'c>, PgStoreError> {
    use sqlx::Connection as _;
    let prologue = TenantTxPrologue::read(ctx.clone());
    prologue.validate()?;
    let mut tx = conn
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    if let Err(err) = apply_1rtt_8guc_prologue(&mut tx, &prologue, false).await {
        let _ = tx.rollback().await;
        return Err(err);
    }

    Ok(TenantTx {
        tx,
        prologue,
        pending_sync_changes: Vec::new(),
    })
}

/// Captures the normalized post-commit WAL insert LSN watermark (`axioma.wal_insert_end_lsn()`).
///
/// MUST be invoked strictly AFTER `COMMIT` so the commit WAL record is included in the watermark.
pub async fn capture_post_commit_wal_lsn(rw_pool: &PgPool) -> Result<String, PgStoreError> {
    let lsn: String = sqlx::query_scalar("SELECT axioma.wal_insert_end_lsn()::text")
        .fetch_one(rw_pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    Ok(lsn)
}

/// Captures the normalized post-commit WAL insert LSN watermark on an already-committed connection.
pub(crate) async fn capture_post_commit_wal_lsn_on_conn_impl(
    conn: &mut PgConnection,
) -> Result<String, PgStoreError> {
    let lsn: String = sqlx::query_scalar("SELECT axioma.wal_insert_end_lsn()::text")
        .fetch_one(conn)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    Ok(lsn)
}

/// Maps a raw [`sqlx::Error`] into a canonical [`PgStoreError`] suitable for RFC 9457
/// `ProblemDetails` translation without leaking sensitive existence-oracle details.
pub fn map_sqlx_error(err: sqlx::Error, org_id: &str) -> PgStoreError {
    if let sqlx::Error::Database(ref db_err) = err {
        let code = db_err.code();
        let msg = db_err.message();
        if code.as_deref() == Some("42501") {
            return PgStoreError::RlsViolation(format!("{org_id}: {msg}"));
        }
        if code.as_deref() == Some("23514") && msg.contains("I3_INVALID_STORNO_TARGET") {
            return PgStoreError::InvalidStornoTarget;
        }
        if code.as_deref() == Some("55000")
            && (msg.contains("ERR_WORM_IMMUTABLE") || msg.contains("ERR_TEMPORAL_UPDATE_FORBIDDEN"))
        {
            return PgStoreError::WormImmutable(format!("{org_id}: {msg}"));
        }
        if msg.contains("ERR_AUTHZ_VALID_UNTIL_EXPIRED") {
            return PgStoreError::PartnerSessionRevoked(format!("{org_id}: {msg}"));
        }
        if msg.contains("WRITER_SUPERSEDED_BY_RECOVERY") {
            return PgStoreError::WriterSuperseded(format!("{org_id}: {msg}"));
        }
        if msg.contains("AXIOMA_AUTHORITY_FENCED") {
            return PgStoreError::AuthorityFenced(format!("{org_id}: {msg}"));
        }
        if code.as_deref() == Some("55000")
            || msg.contains("AXIOMA_PLACEMENT_FENCED")
            || msg.contains("ERR_WRITE_FENCE_CLOSED")
            || msg.contains("ERR_PLACEMENT_EPOCH_STALE")
        {
            return PgStoreError::PlacementFenced(format!("{org_id}: {msg}"));
        }
    }
    PgStoreError::Backend(err.to_string())
}

#[cfg(test)]
mod authz_deadline_tests {
    use super::authz_valid_until_setting;

    #[test]
    fn writes_expire_one_timeout_after_start() {
        assert_eq!(
            authz_valid_until_setting(true, 1_000, 15_000, None),
            "16000"
        );
    }

    #[test]
    fn explicit_deadline_can_only_tighten() {
        assert_eq!(
            authz_valid_until_setting(true, 1_000, 15_000, Some(5_000)),
            "5000"
        );
        assert_eq!(
            authz_valid_until_setting(true, 1_000, 15_000, Some(99_000)),
            "16000"
        );
    }

    #[test]
    fn reads_set_no_deadline() {
        assert_eq!(authz_valid_until_setting(false, 1_000, 15_000, Some(5)), "");
    }

    #[test]
    fn deadline_saturates_instead_of_overflowing() {
        assert_eq!(
            authz_valid_until_setting(true, i64::MAX, 15_000, None),
            i64::MAX.to_string()
        );
    }
}
