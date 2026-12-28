//! PostgreSQL 19 storage kernel facade over [`erp_sdk_store_pg::kernel`].

pub mod safe_migrator;

pub use crate::outbox;
pub use crate::placement_router;
pub use crate::pool_factory;
pub use crate::tenant_tx;
pub use crate::token_bucket;
pub use erp_sdk_store_pg::kernel::{
    CAS_OID_HEX_LEN, compute_tenant_cas_oid, derive_tenant_cas_salt, hmac_cas_oid,
    sanitize_sqlx_error, sanitize_sqlx_error_without_sql, sanitized_error, scrub_pg_driver_message,
    tenant_cas_object_path,
};

pub use safe_migrator::{
    KNOWN_POOLER_PORTS, PG_DIRECT_MIGRATOR_DEFAULT_PORT, PG_MIGRATOR_MAX_LOCK_TIMEOUT_MS,
    PgDirectMigratorConfig, PgNotValidConstraintPlan, validate_safe_ddl_statement,
};
