//! PostgreSQL direct-port `lock_timeout` and two-phase `NOT VALID` safe migrator helpers.
//!
//! Prevents OLTP outages during schema migrations:
//! 1. Enforces direct PostgreSQL port (rejects pooler ports such as Odyssey/PgBouncer `6432`)
//!    and the mandatory `aifina_migrator` login role.
//! 2. Enforces bounded `SET LOCAL lock_timeout` (`<= 5_000 ms`) so DDL never queues OLTP traffic.
//! 3. Enforces two-phase constraint additions (`ADD CONSTRAINT ... NOT VALID` followed by
//!    separate `VALIDATE CONSTRAINT`) and `CREATE INDEX CONCURRENTLY`.

use sqlx::postgres::PgConnectOptions;

use crate::pool_factory::{DataPlanePoolFactory, PgStoreError, PoolFactoryConfig, PoolProfile};

/// Standard direct PostgreSQL port (`:5432`).
pub const PG_DIRECT_MIGRATOR_DEFAULT_PORT: u16 = 5432;

/// Hard upper bound for migration `lock_timeout` in milliseconds (`5 s`).
pub const PG_MIGRATOR_MAX_LOCK_TIMEOUT_MS: u32 = 5_000;

/// Connection pooler ports forbidden for direct DDL migrations (`Odyssey` / `PgBouncer`).
pub const KNOWN_POOLER_PORTS: [u16; 2] = [6432, 6433];

/// Validated configuration for direct-port PostgreSQL schema migrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgDirectMigratorConfig {
    /// Direct PostgreSQL DSN (`postgres://aifina_migrator:...@host:5432/db`).
    pub dsn: String,
    /// Bounded `lock_timeout` in milliseconds (`1..=5_000 ms`).
    pub lock_timeout_ms: u32,
    /// Bounded DDL `statement_timeout` in milliseconds (`1..=300_000 ms`).
    pub statement_timeout_ms: u32,
    /// When `true` (default), rejects known pooler ports (`6432`, `6433`).
    pub require_direct_port: bool,
}

impl PgDirectMigratorConfig {
    /// Creates a hardened direct-port migrator configuration with a `2_000 ms` `lock_timeout`.
    #[must_use]
    pub fn new(dsn: impl Into<String>) -> Self {
        Self {
            dsn: dsn.into(),
            lock_timeout_ms: 2_000,
            statement_timeout_ms: 60_000,
            require_direct_port: true,
        }
    }

    /// Validates login role (`aifina_migrator`), direct port (rejecting pooler ports), and
    /// bounded `lock_timeout` (`1..=5_000 ms`).
    pub fn validate(&self) -> Result<PgConnectOptions, PgStoreError> {
        if self.lock_timeout_ms == 0 || self.lock_timeout_ms > PG_MIGRATOR_MAX_LOCK_TIMEOUT_MS {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "migrator lock_timeout_ms {} must be in 1..={PG_MIGRATOR_MAX_LOCK_TIMEOUT_MS}",
                self.lock_timeout_ms
            )));
        }
        let opts = DataPlanePoolFactory::validate_config(&PoolFactoryConfig {
            dsn: self.dsn.clone(),
            profile: PoolProfile::DirectMigrator,
            max_connections: 1,
            acquire_timeout_ms: 5_000,
            enable_migrations: true,
        })?;
        let port = opts.get_port();
        if self.require_direct_port && KNOWN_POOLER_PORTS.contains(&port) {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "direct migrator refuses pooler port :{port}; connect directly to PostgreSQL :{PG_DIRECT_MIGRATOR_DEFAULT_PORT}"
            )));
        }
        Ok(opts)
    }

    /// Returns the transaction-local timeout prologue executed at the start of every migration TX.
    #[must_use]
    pub fn lock_timeout_prologue_sql(&self) -> String {
        let lock_ms = self
            .lock_timeout_ms
            .clamp(1, PG_MIGRATOR_MAX_LOCK_TIMEOUT_MS);
        let stmt_ms = self.statement_timeout_ms.clamp(1, 300_000);
        format!(
            "SET LOCAL lock_timeout = '{lock_ms}ms'; SET LOCAL statement_timeout = '{stmt_ms}ms';"
        )
    }
}

/// Two-phase online PostgreSQL constraint migration plan (`NOT VALID` + `VALIDATE CONSTRAINT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgNotValidConstraintPlan {
    /// Phase 1 DDL: acquires brief metadata lock under `lock_timeout` without scanning existing rows.
    pub phase1_add_not_valid_sql: String,
    /// Phase 2 DDL: validates existing rows under `SHARE UPDATE EXCLUSIVE` (non-blocking for OLTP).
    pub phase2_validate_sql: String,
}

impl PgNotValidConstraintPlan {
    /// Builds a validated two-phase `NOT VALID` + `VALIDATE CONSTRAINT` SQL plan.
    pub fn build(
        table: &str,
        constraint_name: &str,
        constraint_body: &str,
    ) -> Result<Self, PgStoreError> {
        validate_pg_ident(table)?;
        validate_pg_ident(constraint_name)?;
        let body = constraint_body.trim();
        if body.is_empty() || body.contains(';') {
            return Err(PgStoreError::MaintenanceRejected(
                "constraint body must be a single non-empty expression without `;`".into(),
            ));
        }
        Ok(Self {
            phase1_add_not_valid_sql: format!(
                "ALTER TABLE {table} ADD CONSTRAINT {constraint_name} {body} NOT VALID;"
            ),
            phase2_validate_sql: format!(
                "ALTER TABLE {table} VALIDATE CONSTRAINT {constraint_name};"
            ),
        })
    }
}

/// Rejects unsafe blocking DDL statements that omit `NOT VALID` on `ADD CONSTRAINT CHECK/FOREIGN KEY`
/// or omit `CONCURRENTLY` on `CREATE [UNIQUE] INDEX`.
pub fn validate_safe_ddl_statement(sql: &str) -> Result<(), PgStoreError> {
    let normalized = sql
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase();
    if normalized.contains("ADD CONSTRAINT")
        && (normalized.contains("CHECK") || normalized.contains("FOREIGN KEY"))
        && !normalized.contains("NOT VALID")
    {
        return Err(PgStoreError::MaintenanceRejected(
            "blocking `ADD CONSTRAINT CHECK/FOREIGN KEY` must specify `NOT VALID` followed by `VALIDATE CONSTRAINT`".into(),
        ));
    }
    if (normalized.starts_with("CREATE INDEX") || normalized.starts_with("CREATE UNIQUE INDEX"))
        && !normalized.contains("CONCURRENTLY")
    {
        return Err(PgStoreError::MaintenanceRejected(
            "blocking `CREATE INDEX` on live PG tables must use `CONCURRENTLY`".into(),
        ));
    }
    Ok(())
}

fn validate_pg_ident(ident: &str) -> Result<(), PgStoreError> {
    if ident.is_empty()
        || !ident
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
    {
        return Err(PgStoreError::MaintenanceRejected(format!(
            "invalid PostgreSQL identifier `{ident}`"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_migrator_rejects_pooler_port_and_enforces_lock_timeout_and_not_valid()
    -> Result<(), Box<dyn std::error::Error>> {
        let pooler = PgDirectMigratorConfig::new("postgres://aifina_migrator:pw@127.0.0.1:6432/db");
        assert!(matches!(
            pooler.validate(),
            Err(PgStoreError::MaintenanceRejected(_))
        ));

        let mut bad_timeout =
            PgDirectMigratorConfig::new("postgres://aifina_migrator:pw@127.0.0.1:5432/db");
        bad_timeout.lock_timeout_ms = 15_000;
        assert!(bad_timeout.validate().is_err());

        let good = PgDirectMigratorConfig::new("postgres://aifina_migrator:pw@127.0.0.1:5432/db");
        assert!(good.validate().is_ok());
        assert!(
            good.lock_timeout_prologue_sql()
                .contains("lock_timeout = '2000ms'")
        );

        let plan = PgNotValidConstraintPlan::build(
            "public.fin_journal_entry",
            "chk_amount_non_negative",
            "CHECK (total_minor >= 0)",
        )?;
        assert!(validate_safe_ddl_statement(&plan.phase1_add_not_valid_sql).is_ok());
        assert!(plan.phase2_validate_sql.contains("VALIDATE CONSTRAINT"));

        assert!(
            validate_safe_ddl_statement(
                "ALTER TABLE fin_journal_entry ADD CONSTRAINT chk_x CHECK (total_minor >= 0);"
            )
            .is_err()
        );
        assert!(validate_safe_ddl_statement("CREATE INDEX idx_x ON t(a);").is_err());
        assert!(validate_safe_ddl_statement("CREATE INDEX CONCURRENTLY idx_x ON t(a);").is_ok());
        Ok(())
    }
}
