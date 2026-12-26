//! Single-source Dual-DB schema extension enforcing permanent basis `B` uniqueness (`C48a`).
//!
//! Strictly additive alongside `ext_identity_link` so legacy rows and prior write paths remain
//! readable. Scoped by `org_id` with paired PG 19 `FORCE ROW LEVEL SECURITY`.
use crate::{
    ColumnSpec, DualDbDdlCompiler, IndexSpec, LogicalType, MutabilityPolicy, RlsConfig,
    SchemaGenError, TableSpec,
};

/// Canonical table name storing one draft reservation per permanent basis `B` within `O`.
pub const TABLE_NAME: &str = "ext_sibling_draft_basis";

/// Returns the declarative [`TableSpec`] for `sibling_draft_basis`.
pub fn basis_table_spec() -> TableSpec {
    TableSpec {
        schema: "public",
        name: TABLE_NAME,
        columns: vec![
            ColumnSpec::not_null("org_id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("basis_key_sha256", LogicalType::CanonicalText),
            ColumnSpec::not_null("external_system", LogicalType::CanonicalText),
            ColumnSpec::not_null("source_kind", LogicalType::CanonicalText),
            ColumnSpec::not_null("source_id", LogicalType::CanonicalText),
            ColumnSpec::not_null("target_kind", LogicalType::CanonicalText),
            ColumnSpec::not_null("settlement_part_id", LogicalType::CanonicalText),
            ColumnSpec::not_null("deal_uuid", LogicalType::CanonicalText),
            ColumnSpec::not_null("snapshot_revision", LogicalType::UnixEpochMsI64),
            ColumnSpec::not_null("attempt_key", LogicalType::CanonicalText),
            ColumnSpec::not_null("body_digest_sha256", LogicalType::CanonicalText),
            ColumnSpec::not_null("operation_id", LogicalType::CanonicalText),
            ColumnSpec::not_null("document_id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("cmd_receipt_id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("document_version", LogicalType::UnixEpochMsI64),
            ColumnSpec::not_null("status", LogicalType::CanonicalText),
            ColumnSpec::not_null("created_at_utc_ms", LogicalType::UnixEpochMsI64),
            ColumnSpec::not_null("updated_at_utc_ms", LogicalType::UnixEpochMsI64),
        ],
        primary_key: vec!["org_id", "basis_key_sha256"],
        indexes: vec![
            IndexSpec {
                name: "ext_sibling_draft_basis_doc_uq",
                columns: vec!["org_id", "document_id"],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "ext_sibling_draft_basis_attempt_uq",
                columns: vec!["org_id", "attempt_key"],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "ext_sibling_draft_basis_deal_idx",
                columns: vec!["org_id", "deal_uuid"],
                unique: false,
                where_clause: None,
            },
        ],
        mutability: MutabilityPolicy::MutableTenant {
            allow_delete: false,
        },
        rls: RlsConfig::tenant(),
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

/// Compiles `sibling_draft_basis` DDL for PostgreSQL 19 (`postgres = true`) or SQLite STRICT (`false`).
pub fn basis_schema(postgres: bool) -> Result<String, SchemaGenError> {
    let table = basis_table_spec();
    if postgres {
        DualDbDdlCompiler::compile_pg19(&table)
    } else {
        DualDbDdlCompiler::compile_sqlite_strict(&table)
    }
}
