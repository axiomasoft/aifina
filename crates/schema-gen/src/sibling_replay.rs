//! Cluster-wide and standalone sibling replay registry.
use crate::{
    ColumnSpec, DualDbDdlCompiler, IndexSpec, LogicalType, MutabilityPolicy, RlsConfig,
    SchemaGenError, TableSpec,
};

/// Generate the same primary key and expiry index for the two admission stores.
pub fn replay_schema(postgres: bool) -> Result<String, SchemaGenError> {
    let table = TableSpec {
        schema: "aifina_cp",
        name: "auth_jti_seen",
        columns: vec![
            ColumnSpec::not_null("jti", LogicalType::CanonicalText),
            ColumnSpec::not_null("sibling_policy_epoch", LogicalType::CanonicalText),
            ColumnSpec::not_null("correlation_id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("expires_at_utc_ms", LogicalType::UnixEpochMsI64),
        ],
        primary_key: vec!["jti"],
        indexes: vec![IndexSpec {
            name: "auth_jti_seen_expiry",
            columns: vec!["expires_at_utc_ms"],
            unique: false,
            where_clause: None,
        }],
        mutability: MutabilityPolicy::MutableTenant { allow_delete: true },
        rls: RlsConfig::global_catalog(),
        sync_class: crate::SyncClass::ClassCMasterData,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };
    if postgres {
        DualDbDdlCompiler::compile_pg19(&table)
    } else {
        DualDbDdlCompiler::compile_sqlite_strict(&table)
    }
}
