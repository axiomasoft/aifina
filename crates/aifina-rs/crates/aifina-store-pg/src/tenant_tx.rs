//! `TenantTx` 1-RTT 8-GUC transaction prologue, `pg_advisory_xact_lock_shared` cutover
//! serialization, OLTP `statement_timeout <= 15000ms` cap, `axioma.assert_write_admission`
//! fencing, and post-commit WAL watermark capture (`DDL 00 §3.2`, `ADR-010`, `P2.2 §3.3`).

use aifina_core::{PrefixedUlid, TenantCtx};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

tokio::task_local! {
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

/// Non-overridable OLTP transaction `statement_timeout` ceiling (`15_000 ms`, `P2.2 §3.3`).
pub const MAX_OLTP_STATEMENT_TIMEOUT_MS: u32 = 15_000;

/// Minimum allowed OLTP transaction `statement_timeout` (`100 ms`).
pub const MIN_OLTP_STATEMENT_TIMEOUT_MS: u32 = 100;

/// Validated 8-GUC context applied transaction-locally (`is_local = true`) in [`TenantTx`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantPrologueCtx {
    /// `$1` — `axioma.tenant_id` (`ten_...`).
    pub tenant_id: String,
    /// `$2` — `axioma.org_id` (`org_...`).
    pub org_id: String,
    /// `$3` — `axioma.actor_id` (`usr_...` or `sys:<worker>`).
    pub actor_id: String,
    /// `$4` — `axioma.active_persona` (`|active_persona| == 1`).
    pub active_persona: String,
    /// `$5` — `axioma.visible_direction_ids` (`""`, `"*"`, or CSV of `dir_...`).
    pub visible_direction_ids: String,
    /// `$6` — `axioma.read_sensitive`.
    pub read_sensitive: bool,
    /// `$7` — `axioma.sandbox`.
    pub sandbox: bool,
    /// `$8` — `axioma.placement_epoch` (`>= 1`).
    pub placement_epoch: i64,
}

/// Full [`TenantTx::begin`] descriptor binding the 8 `axioma.*` GUCs, the write-lock flag (`$9`),
/// and the OLTP `statement_timeout` ceiling (`$10`, clamped to `<= 15_000 ms`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantTxPrologue {
    /// Validated 8-GUC context (`$1..$8`).
    pub ctx: TenantPrologueCtx,
    /// `$9` — when `true`, acquires `pg_advisory_xact_lock_shared('org:' || org_id)` in Stmt 1
    /// and opens `BEGIN ISOLATION LEVEL READ COMMITTED`; when `false`, opens
    /// `BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY`.
    pub is_write: bool,
    /// `$10` — local OLTP `statement_timeout` in milliseconds (clamped to `100..=15_000`).
    pub statement_timeout_ms: u32,
}

impl TenantTxPrologue {
    /// Creates a write prologue with default `15_000 ms` OLTP timeout cap.
    #[must_use]
    pub fn write(ctx: TenantPrologueCtx) -> Self {
        Self {
            ctx,
            is_write: true,
            statement_timeout_ms: MAX_OLTP_STATEMENT_TIMEOUT_MS,
        }
    }

    /// Creates a read-only prologue with default `15_000 ms` OLTP timeout cap.
    #[must_use]
    pub fn read(ctx: TenantPrologueCtx) -> Self {
        Self {
            ctx,
            is_write: false,
            statement_timeout_ms: MAX_OLTP_STATEMENT_TIMEOUT_MS,
        }
    }

    /// Sets an explicit OLTP `statement_timeout_ms` (clamped to `100..=15_000 ms` on begin).
    #[must_use]
    pub const fn with_statement_timeout_ms(mut self, timeout_ms: u32) -> Self {
        self.statement_timeout_ms = timeout_ms;
        self
    }

    /// Returns the effective clamped OLTP `statement_timeout` in milliseconds (`<= 15_000 ms`).
    #[must_use]
    pub const fn effective_statement_timeout_ms(&self) -> u32 {
        if self.statement_timeout_ms < MIN_OLTP_STATEMENT_TIMEOUT_MS {
            MIN_OLTP_STATEMENT_TIMEOUT_MS
        } else if self.statement_timeout_ms > MAX_OLTP_STATEMENT_TIMEOUT_MS {
            MAX_OLTP_STATEMENT_TIMEOUT_MS
        } else {
            self.statement_timeout_ms
        }
    }

    /// Validates all 8 GUC context fields before pool checkout.
    pub fn validate(&self) -> Result<(), PgStoreError> {
        self.ctx.validate()
    }
}

fn is_valid_actor_id(actor_id: &str) -> bool {
    if PrefixedUlid::parse_with_prefix("usr", actor_id).is_ok() {
        return true;
    }
    if let Some(worker) = actor_id.strip_prefix("sys:") {
        return !worker.is_empty()
            && worker.len() <= 64
            && worker
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.');
    }
    false
}

/// Canonicalizes an authenticated role/persona token into the canonical `axioma.active_persona`
/// value enforced by PostgreSQL 19 RLS (`builtin.auditor` -> `external_auditor`, etc.).
#[must_use]
pub fn canonicalize_active_persona(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed {
        "builtin.owner" | "owner" => "owner".to_owned(),
        "builtin.cfo" | "cfo" => "cfo".to_owned(),
        "builtin.chief_accountant" | "chief_accountant" => "chief_accountant".to_owned(),
        "builtin.accountant" | "primary_accountant" => "primary_accountant".to_owned(),
        "builtin.treasury_operator" | "bank_treasury_operator" => {
            "bank_treasury_operator".to_owned()
        }
        "builtin.payroll_specialist" | "hr_payroll" => "hr_payroll".to_owned(),
        "builtin.warehouse_manager" | "warehouse_marketplace" => "warehouse_marketplace".to_owned(),
        "builtin.auditor" | "external_auditor" => "external_auditor".to_owned(),
        "builtin.org_admin" | "org_admin" => "org_admin".to_owned(),
        "builtin.instance_admin" | "instance_admin" => "instance_admin".to_owned(),
        other => other.to_owned(),
    }
}

fn is_valid_persona(persona: &str) -> bool {
    !persona.is_empty()
        && persona.len() <= 96
        && persona
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.' || b == b':')
}

impl TenantPrologueCtx {
    /// Builds a validated [`TenantPrologueCtx`] from a server-verified [`TenantCtx`],
    /// propagating the verified `visible_direction_ids` and `read_sensitive` permissions
    /// without escalation (empty direction scope never expands to `*`).
    pub fn from_verified_tenant_ctx(
        ctx: &TenantCtx,
        placement_epoch: i64,
        sandbox: bool,
    ) -> Result<Self, PgStoreError> {
        Self::from_tenant_ctx(
            ctx,
            placement_epoch,
            ctx.visible_direction_ids.as_str(),
            ctx.read_sensitive,
            sandbox,
        )
    }

    /// Builds a validated [`TenantPrologueCtx`] from a server-verified [`TenantCtx`] with
    /// explicit direction/sensitivity overrides (for tests or system workers).
    pub fn from_tenant_ctx(
        ctx: &TenantCtx,
        placement_epoch: i64,
        visible_direction_ids: impl Into<String>,
        read_sensitive: bool,
        sandbox: bool,
    ) -> Result<Self, PgStoreError> {
        let prologue = Self {
            tenant_id: ctx.tenant_id.to_string(),
            org_id: ctx.org_id.to_string(),
            actor_id: ctx.actor_id.to_string(),
            active_persona: canonicalize_active_persona(&ctx.active_role_id),
            visible_direction_ids: visible_direction_ids.into(),
            read_sensitive,
            sandbox,
            placement_epoch,
        };
        prologue.validate()?;
        Ok(prologue)
    }

    /// Validates all 8 GUC context fields fail-closed BEFORE checking out a connection from the pool.
    pub fn validate(&self) -> Result<(), PgStoreError> {
        PrefixedUlid::parse_with_prefix("ten", &self.tenant_id)
            .map_err(|e| PgStoreError::InvalidPrologue(format!("invalid tenant_id: {e}")))?;
        PrefixedUlid::parse_with_prefix("org", &self.org_id)
            .map_err(|e| PgStoreError::InvalidPrologue(format!("invalid org_id: {e}")))?;
        if !is_valid_actor_id(&self.actor_id) {
            return Err(PgStoreError::InvalidPrologue(format!(
                "invalid actor_id `{}` (expected usr_<ULID> or sys:<worker>)",
                self.actor_id
            )));
        }
        if !is_valid_persona(&self.active_persona) {
            return Err(PgStoreError::InvalidPrologue(format!(
                "invalid active_persona `{}`",
                self.active_persona
            )));
        }
        let dirs = self.visible_direction_ids.trim();
        if !dirs.is_empty() && dirs != "*" {
            for tok in dirs.split(',') {
                let t = tok.trim();
                PrefixedUlid::parse_with_prefix("dir", t).map_err(|e| {
                    PgStoreError::InvalidPrologue(format!(
                        "invalid visible_direction_ids entry `{t}`: {e}"
                    ))
                })?;
            }
        }
        if self.placement_epoch < 1 {
            return Err(PgStoreError::InvalidPrologue(format!(
                "placement_epoch must be >= 1, got {}",
                self.placement_epoch
            )));
        }
        Ok(())
    }
}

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

        if let Err(err) = apply_1rtt_8guc_prologue(
            &mut tx,
            &prologue.ctx,
            prologue.is_write,
            prologue.effective_statement_timeout_ms(),
        )
        .await
        {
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

    /// Returns whether this transaction was opened for write (`$9 = true`).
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

/// Applies the atomic 1-RTT 8-GUC prologue (`is_local = true`), local OLTP `statement_timeout`
/// (`<= 15_000 ms`), and conditional shared `org:` transaction lock (`$9::boolean`) on an
/// already-started transaction.
async fn apply_1rtt_8guc_prologue(
    conn: &mut PgConnection,
    ctx: &TenantPrologueCtx,
    is_write: bool,
    capped_timeout_ms: u32,
) -> Result<(), PgStoreError> {
    ctx.validate()?;
    let timeout_ms =
        capped_timeout_ms.clamp(MIN_OLTP_STATEMENT_TIMEOUT_MS, MAX_OLTP_STATEMENT_TIMEOUT_MS);
    let read_sens_str = if ctx.read_sensitive { "true" } else { "false" };
    let sandbox_str = if ctx.sandbox { "true" } else { "false" };
    let epoch_str = ctx.placement_epoch.to_string();
    let timeout_str = format!("{timeout_ms}ms");
    let authz_valid_until_str = if is_write {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        let default_until = now_ms.saturating_add(i64::from(timeout_ms));
        let effective = current_authz_valid_until_ms()
            .map_or(default_until, |explicit| explicit.min(default_until));
        effective.to_string()
    } else {
        String::new()
    };

    // Single 1-RTT parameterized SELECT strictly as the first statement after BEGIN:
    //   $1..$8 = 8 canonical axioma.* local GUCs
    //   $9     = write flag (takes pg_advisory_xact_lock_shared('org:' || $2) on writes)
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
    .bind(is_write)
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

    if let Err(err) = apply_1rtt_8guc_prologue(
        &mut tx,
        &prologue.ctx,
        false,
        prologue.effective_statement_timeout_ms(),
    )
    .await
    {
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
