//! Generic PostgreSQL 19 storage kernel separated from domain `src/adapters/`.
//!
//! Contains the reusable platform storage primitives (`TenantTx`, `DataPlanePoolFactory`,
//! `PerOrgTokenBucket`, `PlacementRouter`, `PgOutboxStore`, PII-safe `SanitizedDbError`
//! wrapping, direct-port `lock_timeout` + `NOT VALID` safe migrator guards, and leak-free
//! per-tenant `HMAC-SHA256` CAS OID derivation).

pub mod hmac_cas_oid;
pub mod safe_migrator;
pub mod sanitized_error;

pub use crate::outbox;
pub use crate::placement_router;
pub use crate::pool_factory;
pub use crate::tenant_tx;
pub use crate::token_bucket;

pub use hmac_cas_oid::{
    CAS_OID_HEX_LEN, compute_tenant_cas_oid, derive_tenant_cas_salt, tenant_cas_object_path,
};
pub use safe_migrator::{
    KNOWN_POOLER_PORTS, PG_DIRECT_MIGRATOR_DEFAULT_PORT, PG_MIGRATOR_MAX_LOCK_TIMEOUT_MS,
    PgDirectMigratorConfig, PgNotValidConstraintPlan, validate_safe_ddl_statement,
};
pub use sanitized_error::{sanitize_sqlx_error, sanitize_sqlx_error_without_sql};
