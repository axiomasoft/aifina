//! `TenantTx` 1-RTT 8-GUC transaction prologue, `pg_advisory_xact_lock_shared` cutover
//! serialization, `axioma.assert_write_admission` fencing, and post-commit WAL watermark capture.

use aifina_core::{PrefixedUlid, TenantCtx};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::pool_factory::PgStoreError;

/// Validated 8-GUC context applied transaction-locally (`is_local = true`) in [`TenantTx`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantPrologueCtx {
    /// `axioma.tenant_id` (`ten_...`).
    pub tenant_id: String,
    /// `axioma.org_id` (`org_...`).
    pub org_id: String,
    /// `axioma.actor_id` (`usr_...` or `sys:<worker>`).
    pub actor_id: String,
    /// `axioma.active_persona` (`|active_persona| == 1`).
    pub active_persona: String,
    /// `axioma.visible_direction_ids` (`"*"` or CSV of `dir_...`).
    pub visible_direction_ids: String,
    /// `axioma.read_sensitive`.
    pub read_sensitive: bool,
    /// `axioma.sandbox`.
    pub sandbox: bool,
    /// `axioma.placement_epoch` (`>= 1`).
    pub placement_epoch: i64,
}

impl TenantPrologueCtx {
    /// Builds a validated [`TenantPrologueCtx`] from a server-verified [`TenantCtx`],
    /// propagating the verified `visible_direction_ids` and `read_sensitive` permissions
    /// without escalation.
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
            active_persona: ctx.active_role_id.clone(),
            visible_direction_ids: visible_direction_ids.into(),
            read_sensitive,
            sandbox,
            placement_epoch,
        };
        prologue.validate()?;
        Ok(prologue)
    }

    /// Validates all 8 GUC context fields before issuing SQL.
    pub fn validate(&self) -> Result<(), PgStoreError> {
        PrefixedUlid::parse_with_prefix("ten", &self.tenant_id)
            .map_err(|e| PgStoreError::InvalidPrologue(format!("invalid tenant_id: {e}")))?;
        PrefixedUlid::parse_with_prefix("org", &self.org_id)
            .map_err(|e| PgStoreError::InvalidPrologue(format!("invalid org_id: {e}")))?;
        if self.actor_id.trim().is_empty() {
            return Err(PgStoreError::InvalidPrologue("empty actor_id".to_owned()));
        }
        if self.active_persona.trim().is_empty() {
            return Err(PgStoreError::InvalidPrologue(
                "empty active_persona".to_owned(),
            ));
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

/// Active PostgreSQL transaction scoped by 8 local GUCs and (for writes) `assert_write_admission`.
pub struct TenantTx<'a> {
    tx: Transaction<'a, Postgres>,
    org_id: String,
    is_write: bool,
}

impl<'a> TenantTx<'a> {
    /// Mutable access to the underlying `PgConnection` inside this transaction.
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    /// Organization ID bound to this transaction.
    #[must_use]
    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    /// Returns whether this transaction was opened for write (`assert_write_admission` enforced).
    #[must_use]
    pub const fn is_write(&self) -> bool {
        self.is_write
    }

    /// Commits the transaction atomically.
    pub async fn commit(self) -> Result<(), PgStoreError> {
        self.tx
            .commit()
            .await
            .map_err(|e| map_sqlx_error(e, &self.org_id))
    }

    /// Explicitly rolls back the transaction.
    pub async fn rollback(self) -> Result<(), PgStoreError> {
        self.tx
            .rollback()
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))
    }

    /// Executes `pg_sleep(duration_ms / 1000.0)` inside this open PostgreSQL transaction
    /// (for concurrency/noisy-neighbor and fencing tests requiring real open PG transactions).
    pub async fn sleep_ms_in_tx(&mut self, duration_ms: u32) -> Result<(), PgStoreError> {
        sqlx::query("SELECT pg_sleep($1::bigint / 1000.0)")
            .bind(i64::from(duration_ms))
            .execute(&mut *self.tx)
            .await
            .map_err(|e| map_sqlx_error(e, &self.org_id))?;
        Ok(())
    }
}

/// Applies the 1-RTT 8-GUC prologue (`is_local = true`) on an already-started transaction.
///
/// Write transactions acquire `(1) core_organization FOR SHARE` then
/// `(2) pg_advisory_xact_lock_shared('org:' || org_id)` inside `axioma.assert_write_admission`
/// to preserve strict deadlock-free lock ordering with concurrent fence updates.
async fn apply_8guc_prologue(
    conn: &mut PgConnection,
    ctx: &TenantPrologueCtx,
) -> Result<(), PgStoreError> {
    ctx.validate()?;

    sqlx::query("SET LOCAL statement_timeout = '15000ms'")
        .execute(&mut *conn)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    let read_sens_str = if ctx.read_sensitive { "true" } else { "false" };
    let sandbox_str = if ctx.sandbox { "true" } else { "false" };
    let epoch_str = ctx.placement_epoch.to_string();

    sqlx::query(
        "SELECT
            set_config('axioma.tenant_id',             $1, true),
            set_config('axioma.org_id',                $2, true),
            set_config('axioma.actor_id',              $3, true),
            set_config('axioma.active_persona',        $4, true),
            set_config('axioma.visible_direction_ids', $5, true),
            set_config('axioma.read_sensitive',        $6, true),
            set_config('axioma.sandbox',               $7, true),
            set_config('axioma.placement_epoch',       $8, true)",
    )
    .bind(&ctx.tenant_id)
    .bind(&ctx.org_id)
    .bind(&ctx.actor_id)
    .bind(&ctx.active_persona)
    .bind(&ctx.visible_direction_ids)
    .bind(read_sens_str)
    .bind(sandbox_str)
    .bind(epoch_str)
    .execute(&mut *conn)
    .await
    .map_err(|e| map_sqlx_error(e, &ctx.org_id))?;

    Ok(())
}

/// Opens a write transaction with 1-RTT 8-GUC prologue and `axioma.assert_write_admission(org_id)`
/// (which acquires `core_organization FOR SHARE` followed by `pg_advisory_xact_lock_shared`).
///
/// On `SQLSTATE 55000` (`AXIOMA_PLACEMENT_FENCED`), rolls back immediately and returns
/// [`PgStoreError::PlacementFenced`].
pub async fn begin_write_tx<'a>(
    pool: &'a PgPool,
    ctx: &TenantPrologueCtx,
) -> Result<TenantTx<'a>, PgStoreError> {
    ctx.validate()?;
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    if let Err(err) = apply_8guc_prologue(&mut tx, ctx).await {
        let _ = tx.rollback().await;
        return Err(err);
    }

    if let Err(err) = sqlx::query("SELECT axioma.assert_write_admission($1)")
        .bind(&ctx.org_id)
        .execute(&mut *tx)
        .await
    {
        let mapped = map_sqlx_error(err, &ctx.org_id);
        let _ = tx.rollback().await;
        return Err(mapped);
    }

    Ok(TenantTx {
        tx,
        org_id: ctx.org_id.clone(),
        is_write: true,
    })
}

/// Opens a read-only transaction (`BEGIN READ ONLY`) with 1-RTT 8-GUC prologue.
pub async fn begin_read_tx<'a>(
    pool: &'a PgPool,
    ctx: &TenantPrologueCtx,
) -> Result<TenantTx<'a>, PgStoreError> {
    ctx.validate()?;
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    if let Err(err) = sqlx::query("SET TRANSACTION READ ONLY")
        .execute(&mut *tx)
        .await
    {
        let _ = tx.rollback().await;
        return Err(PgStoreError::Backend(err.to_string()));
    }

    if let Err(err) = apply_8guc_prologue(&mut tx, ctx).await {
        let _ = tx.rollback().await;
        return Err(err);
    }

    Ok(TenantTx {
        tx,
        org_id: ctx.org_id.clone(),
        is_write: false,
    })
}

/// Applies 8-GUC prologue on an already-checked-out connection that entered `BEGIN READ ONLY`
/// (used after `WAIT FOR LSN` on a dedicated RO standby connection).
pub async fn begin_read_tx_on_conn<'c>(
    conn: &'c mut PgConnection,
    ctx: &TenantPrologueCtx,
) -> Result<TenantTx<'c>, PgStoreError> {
    use sqlx::Connection as _;
    ctx.validate()?;
    let mut tx = conn
        .begin()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    if let Err(err) = sqlx::query("SET TRANSACTION READ ONLY")
        .execute(&mut *tx)
        .await
    {
        let _ = tx.rollback().await;
        return Err(PgStoreError::Backend(err.to_string()));
    }

    if let Err(err) = apply_8guc_prologue(&mut tx, ctx).await {
        let _ = tx.rollback().await;
        return Err(err);
    }

    Ok(TenantTx {
        tx,
        org_id: ctx.org_id.clone(),
        is_write: false,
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

pub(crate) fn map_sqlx_error(err: sqlx::Error, org_id: &str) -> PgStoreError {
    if let sqlx::Error::Database(ref db_err) = err {
        let code = db_err.code();
        let msg = db_err.message();
        if code.as_deref() == Some("55000") || msg.contains("AXIOMA_PLACEMENT_FENCED") {
            return PgStoreError::PlacementFenced(format!("{org_id}: {msg}"));
        }
    }
    PgStoreError::Backend(err.to_string())
}
