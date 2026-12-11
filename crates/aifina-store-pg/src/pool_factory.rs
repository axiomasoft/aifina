//! Fail-closed `sqlx 0.9.1` PostgreSQL pool factory (`#4423` cancel-safe `after_release`,
//! Odyssey `#1623` `statement_cache_capacity(128)`, strict per-profile login role enforcement,
//! typed [`WorkerPool`] isolation, and migration guard).

use std::str::FromStr;
use std::time::Duration;

use aifina_core::ProblemDetails;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

/// Connection pool execution profile (`ADR-009`, `ADR-010`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolProfile {
    /// OLTP HTTP pool via Odyssey (`aifina_runtime`). Migrations strictly forbidden.
    HttpOltp,
    /// Isolated batch worker pool via Odyssey (`aifina_worker`). Migrations strictly forbidden.
    BackgroundWorker,
    /// Dedicated standby read-only pool for `WAIT FOR LSN` (`aifina_runtime`).
    ReadOnlyStandby,
    /// Control Plane runtime pool (`aifina_cp_runtime`). Migrations forbidden on runtime nodes.
    ControlPlaneRuntime,
    /// Direct TCP `:5432` migration & `REPACK (CONCURRENTLY)` coordinator (`aifina_migrator`).
    DirectMigrator,
}

impl PoolProfile {
    /// Returns the single mandatory PostgreSQL login role permitted for this pool profile.
    #[must_use]
    pub const fn expected_role(self) -> &'static str {
        match self {
            Self::HttpOltp | Self::ReadOnlyStandby => "aifina_runtime",
            Self::BackgroundWorker => "aifina_worker",
            Self::ControlPlaneRuntime => "aifina_cp_runtime",
            Self::DirectMigrator => "aifina_migrator",
        }
    }
}

/// Configuration for [`DataPlanePoolFactory::connect`].
#[derive(Debug, Clone)]
pub struct PoolFactoryConfig {
    /// PostgreSQL connection string (`postgres://...`).
    pub dsn: String,
    /// Pool execution profile.
    pub profile: PoolProfile,
    /// Maximum pool connections.
    pub max_connections: u32,
    /// Connection acquire timeout in milliseconds.
    pub acquire_timeout_ms: u64,
    /// Must strictly be `false` on all HTTP/worker/RO/CP runtime profiles.
    pub enable_migrations: bool,
}

/// Strongly-typed isolated PostgreSQL connection pool bound strictly to `aifina_worker`
/// (`PoolProfile::BackgroundWorker`, `enable_migrations = false`).
///
/// Batch writers accept [`WorkerPool`] so heavy chunked jobs can never consume `aifina_runtime`
/// OLTP pool capacity (`ADR-010`).
#[derive(Debug, Clone)]
pub struct WorkerPool {
    pool: PgPool,
}

impl WorkerPool {
    /// Returns a reference to the underlying `aifina_worker` `PgPool`.
    #[must_use]
    pub const fn pool(&self) -> &PgPool {
        &self.pool
    }
}

/// Errors returned by `aifina-store-pg`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PgStoreError {
    /// Attempted to enable schema migrations on a non-migrator runtime/worker pool.
    #[error("migrations are strictly forbidden on non-migrator pools")]
    MigrationsForbiddenOnRuntimePool,

    /// DSN username or live session `current_user` does not match the mandatory `PoolProfile` role.
    #[error("pool login role mismatch: {0}")]
    InvalidPoolRole(String),

    /// Invalid or missing 8-GUC transaction prologue context.
    #[error("invalid tenant prologue context: {0}")]
    InvalidPrologue(String),

    /// Placement epoch or local `write_fence_state` rejected write (`SQLSTATE 55000 AXIOMA_PLACEMENT_FENCED`).
    #[error("placement epoch fenced (AXIOMA_PLACEMENT_FENCED): {0}")]
    PlacementFenced(String),

    /// PostgreSQL Row-Level Security / privilege policy violation (`SQLSTATE 42501`).
    #[error("RLS policy violation (SQLSTATE 42501): {0}")]
    RlsViolation(String),

    /// WORM append-only or temporal supersede-only immutability violation (`SQLSTATE 55000`).
    #[error("WORM immutability violation (SQLSTATE 55000): {0}")]
    WormImmutable(String),

    /// Idempotency-Key reused with a different request payload SHA-256 (`409`).
    #[error("idempotency payload hash mismatch (409)")]
    IdempotencyPayloadMismatch,

    /// Idempotent command is already in flight or ambiguous (`409`).
    #[error("idempotent command in progress or ambiguous: {0}")]
    IdempotencyInProgress(String),

    /// TX2 `lease_token` CAS failed (lease was stolen or missing).
    #[error("TX2 lease_token CAS mismatch: {0}")]
    IdempotencyRevisionMismatch(String),

    /// Shared-pod per-org concurrency cap (`<= 4` OLTP tx) exceeded beyond `<= 1500 ms`.
    #[error("per-org shared-pod concurrency cap exceeded (max 4 OLTP tx)")]
    OrgRateLimited,

    /// Caller requested concurrency or wait limit above hard `Noisy Neighbor Shield` ceiling.
    #[error("requested admission limit exceeds hard ceiling: {0}")]
    AdmissionLimitOverrideRejected(String),

    /// Maintenance operation (`REPACK`) attempted via pooler or on a partitioned parent table.
    #[error("maintenance operation rejected: {0}")]
    MaintenanceRejected(String),

    /// Partner staff / assignment / engagement epoch has been revoked in Control Plane (`403`).
    #[error("partner session revoked: {0}")]
    PartnerSessionRevoked(String),

    /// In-flight confirmation token or autopilot grant invalidated by `engagement_epoch` bump (`409`).
    #[error("stale engagement_epoch conflict: {0}")]
    StaleEngagementConflict(String),

    /// Uniform, non-leaking storno target rejection (`23514 I3_INVALID_STORNO_TARGET`, 0 oracle).
    #[error("invalid storno target")]
    InvalidStornoTarget,

    /// Authority anchor or PITR/clone fence blocked writes (`423 aifina.sys.fenced_reconciliation`).
    #[error("authority fenced for reconciliation: {0}")]
    AuthorityFenced(String),

    /// Writer was superseded by disaster recovery promotion (`409 aifina.sys.writer_superseded_by_recovery`).
    #[error("writer superseded by DR recovery: {0}")]
    WriterSuperseded(String),

    /// ModeMigration cutover aborted cleanly (`503 aifina.migration.cutover_aborted`).
    #[error("mode migration cutover aborted: {0}")]
    CutoverAborted(String),

    /// Plugin module epoch lagged behind `plg_module_epoch` (`503 aifina.plugin.incompatible_or_parked`).
    #[error("plugin module epoch stale (ERR_PLG_MODULE_EPOCH_STALE): {0}")]
    ModuleEpochStale(String),

    /// Domain error from a transactional metadata command.
    #[error("metadata operation rejected: {0}")]
    Metadata(ProblemDetails),

    /// Licensing / slot / grace RFC 9457 error (`402`/`409`/`403`).
    #[error("license enforcement rejected operation: {0}")]
    LicenseProblem(ProblemDetails),

    /// Monotonic clock rollback or integrity tamper detected inside write TX;
    /// business TX must roll back and caller persists `TAMPER_FAIL_CLOSED`.
    #[error("license tamper/clock rollback detected: {reason}")]
    LicenseTamperDetected {
        /// Account ULID.
        account_id: String,
        /// Licensing scope key.
        scope_key: String,
        /// Monotonic high-water mark to persist.
        hwm: i64,
        /// Tamper reason code.
        reason: String,
        /// Canonical `403 aifina.license.clock_rollback_detected`.
        problem: ProblemDetails,
    },

    /// Underlying PostgreSQL / control-plane backend failure.
    #[error("backend error: {0}")]
    Backend(String),
}

impl PgStoreError {
    /// Converts this storage error into a canonical RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn to_problem_details(&self) -> ProblemDetails {
        match self {
            Self::MigrationsForbiddenOnRuntimePool => {
                ProblemDetails::from_code("aifina.infra.migrations_forbidden", self.to_string())
            }
            Self::InvalidPoolRole(msg) | Self::InvalidPrologue(msg) => {
                ProblemDetails::from_code("aifina.auth.permission_denied", msg.clone())
            }
            Self::PlacementFenced(msg) => {
                ProblemDetails::from_code("aifina.sys.placement_fenced", msg.clone())
            }
            Self::AuthorityFenced(msg) => {
                ProblemDetails::from_code("aifina.sys.fenced_reconciliation", msg.clone())
            }
            Self::WriterSuperseded(msg) => {
                ProblemDetails::from_code("aifina.sys.writer_superseded_by_recovery", msg.clone())
            }
            Self::CutoverAborted(msg) => {
                ProblemDetails::from_code("aifina.migration.cutover_aborted", msg.clone())
            }
            Self::ModuleEpochStale(msg) => {
                ProblemDetails::from_code("aifina.plugin.incompatible_or_parked", msg.clone())
                    .with_status(503)
            }
            Self::RlsViolation(msg) => {
                ProblemDetails::from_code("aifina.security.rls_violation", msg.clone())
            }
            Self::WormImmutable(msg) => {
                ProblemDetails::from_code("aifina.ledger.worm_immutable", msg.clone())
            }
            Self::IdempotencyPayloadMismatch => ProblemDetails::from_code(
                "aifina.idempotency.fingerprint_mismatch",
                "Idempotency-Key reused with different payload_sha256 in PG 19 T14 cmd_receipt",
            )
            .with_status(409),
            Self::IdempotencyInProgress(msg) => {
                ProblemDetails::from_code("aifina.idempotency.command_in_progress", msg.clone())
            }
            Self::IdempotencyRevisionMismatch(msg) => {
                ProblemDetails::from_code("aifina.conflict.revision_mismatch", msg.clone())
            }
            Self::OrgRateLimited => ProblemDetails::from_code(
                "aifina.infra.rate_limited",
                "per-org shared-pod concurrency cap (> 4 OLTP tx / > 1500 ms) exceeded",
            ),
            Self::AdmissionLimitOverrideRejected(msg) | Self::MaintenanceRejected(msg) => {
                ProblemDetails::from_code("aifina.validation.invalid_payload", msg.clone())
            }
            Self::PartnerSessionRevoked(msg) => {
                ProblemDetails::from_code("aifina.auth.partner_staff_revoked", msg.clone())
            }
            Self::StaleEngagementConflict(msg) => {
                ProblemDetails::from_code("aifina.state.conflict", msg.clone()).with_status(409)
            }
            Self::InvalidStornoTarget => ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "invalid storno target",
            )
            .with_status(422),
            Self::Metadata(p)
            | Self::LicenseProblem(p)
            | Self::LicenseTamperDetected { problem: p, .. } => p.clone(),
            Self::Backend(msg) => {
                // Driver text can name hosts, roles, tables and constraints: keep it in the
                // server log and give the client a fixed message.
                tracing::error!(detail = %msg, "PostgreSQL backend error");
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "storage backend unavailable",
                )
                .with_status(503)
            }
        }
    }
}

/// Fail-closed PostgreSQL 19 connection pool factory.
pub struct DataPlanePoolFactory;

impl DataPlanePoolFactory {
    /// Validates pool configuration (including mandatory per-profile login role and
    /// `enable_migrations = false` guard) BEFORE attempting network connection or checkout.
    pub fn validate_config(cfg: &PoolFactoryConfig) -> Result<PgConnectOptions, PgStoreError> {
        if cfg.enable_migrations && cfg.profile != PoolProfile::DirectMigrator {
            return Err(PgStoreError::MigrationsForbiddenOnRuntimePool);
        }
        if cfg.dsn.trim().is_empty() {
            return Err(PgStoreError::Backend("empty PostgreSQL DSN".to_owned()));
        }
        if cfg.max_connections == 0 {
            return Err(PgStoreError::Backend(
                "max_connections must be >= 1".to_owned(),
            ));
        }

        let connect_opts = PgConnectOptions::from_str(&cfg.dsn)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let expected_role = cfg.profile.expected_role();
        let actual_user = connect_opts.get_username();
        if actual_user != expected_role {
            return Err(PgStoreError::InvalidPoolRole(format!(
                "profile {:?} requires login role `{expected_role}`, got `{actual_user}`",
                cfg.profile
            )));
        }

        Ok(connect_opts)
    }

    /// Creates a hardened `PgPool` with `statement_cache_capacity(128)`, strict login role
    /// verification (pre-connect AND live `SELECT current_user`), and `sqlx #4423`
    /// `after_release` dirty-connection discard probe (`SELECT now() = statement_timestamp()`).
    pub async fn connect(cfg: &PoolFactoryConfig) -> Result<PgPool, PgStoreError> {
        // statement_cache_capacity(128) caps prepared-statement growth in Odyssey (#1623).
        let connect_opts = Self::validate_config(cfg)?.statement_cache_capacity(128);
        let expected_role = cfg.profile.expected_role();

        let pool = PgPoolOptions::new()
            .max_connections(cfg.max_connections)
            .acquire_timeout(Duration::from_millis(cfg.acquire_timeout_ms))
            .test_before_acquire(false)
            // Guard against sqlx 0.9 cancellation race (#4423): if an async future is cancelled
            // mid-`begin_with`, the connection may be returned with an open transaction. Outside
            // a transaction, `now() == statement_timestamp()`; any mismatch or probe error closes
            // the connection before it re-enters the idle queue.
            // Runs in `after_release`, not `before_acquire`: sqlx executes it in the background
            // release task, so the probe round trip no longer sits on every borrower's acquire path.
            // A connection cannot become dirty while idle, so checking at release is equivalent.
            .after_release(|conn, _meta| {
                Box::pin(async move {
                    // Use Simple Query Protocol (`raw_sql`) so Parse + Execute share one
                    // statement/transaction timestamp on clean idle connections, while any
                    // dirty connection with an open transaction returns `false` and is discarded.
                    use sqlx::Row as _;
                    let probe = sqlx::raw_sql("SELECT now() = statement_timestamp()")
                        .fetch_one(&mut *conn)
                        .await;
                    match probe {
                        Ok(row) => Ok(row.try_get::<bool, _>(0).unwrap_or(false)),
                        Err(_) => Ok(false),
                    }
                })
            })
            .connect_with(connect_opts)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        // Post-connect verification: ensure pooler/server did not remap login to another role.
        let live_user: String = sqlx::query_scalar("SELECT current_user::text")
            .fetch_one(&pool)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        if live_user != expected_role {
            pool.close().await;
            return Err(PgStoreError::InvalidPoolRole(format!(
                "profile {:?} connected as `{live_user}`, expected `{expected_role}`",
                cfg.profile
            )));
        }

        Ok(pool)
    }

    /// Connects an isolated [`WorkerPool`] (`PoolProfile::BackgroundWorker`, `aifina_worker`,
    /// `enable_migrations = false`) for chunked background/batch writes.
    pub async fn connect_worker(
        worker_dsn: &str,
        max_connections: u32,
        acquire_timeout_ms: u64,
    ) -> Result<WorkerPool, PgStoreError> {
        let pool = Self::connect(&PoolFactoryConfig {
            dsn: worker_dsn.to_owned(),
            profile: PoolProfile::BackgroundWorker,
            max_connections,
            acquire_timeout_ms,
            enable_migrations: false,
        })
        .await?;
        Ok(WorkerPool { pool })
    }
}

#[cfg(test)]
mod problem_details_tests {
    use super::PgStoreError;

    #[test]
    fn backend_errors_do_not_leak_driver_text_to_clients() {
        let problem = PgStoreError::Backend(
            "password authentication failed for user \"aifina_runtime\" at db.internal:5432"
                .to_owned(),
        )
        .to_problem_details();
        assert_eq!(problem.status, 503);
        assert_eq!(problem.code, "aifina.infra.upstream_unavailable");
        assert!(!problem.detail.contains("aifina_runtime"));
        assert!(!problem.detail.contains("db.internal"));
    }
}
