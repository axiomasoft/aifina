//! Single-Source Dual-DB Rust Schema Compiler (`PG 19 FORCE RLS` <-> `SQLite 3.54 STRICT`).
//!
//! Generates deterministic PostgreSQL 19.0 and SQLite 3.54+ STRICT migrations from a single
//! declarative [`TableSpec`] manifest (`0` ORM, `0` hand-written `CREATE POLICY` in domain
//! crates, exact `T01..T14` + `fin_entry_seal` parity).

#![forbid(unsafe_code)]

pub mod dual_db_ddl_generator;
pub mod rls_compiler;
pub mod rls_manifest;

pub use dual_db_ddl_generator::{
    ColumnSpec, DualDbDdlCompiler, IndexSpec, LogicalType, MutabilityPolicy, RlsConfig,
    SchemaGenError, TableSpec,
};
pub use rls_compiler::{
    RlsCompiledArtifact, compile_all_pg19_migration, compile_all_sqlite_migration,
    compile_pg19_rls_block, emit_all_migrations,
};
pub use rls_manifest::{
    RlsTableCategory, baseline_table_specs, global_catalog_table_names,
    shared_nullable_org_table_names, tenant_scoped_table_names, worm_table_names,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-schema-gen";

pub mod analytics_tables;
pub mod archive_tables;
pub mod asset_tables;
pub mod bank_statement_tables;
pub mod bank_tables;
mod coa_dimensions_tables;
pub mod edo_tables;
pub mod lease_tables;
mod metadata_tables;

pub use coa_dimensions_tables::is_coa_dimensions_table;

/// Metadata constraints, indexes and compatibility view for pg.
pub const METADATA_PG_GUARDS: &str = concat!(
    include_str!("../../aifina-store-pg/sql/metadata/catalogs.sql"),
    include_str!("../../aifina-store-pg/sql/metadata/registers.sql"),
    include_str!("../../aifina-store-pg/sql/metadata/guards.sql"),
    include_str!("../../aifina-store-pg/sql/metadata/legacy_documents.sql"),
);

/// Metadata constraints, indexes and compatibility view for sqlite.
pub const METADATA_SQLITE_GUARDS: &str = concat!(
    include_str!("../../aifina-store-sqlite/sql/metadata/catalogs.sql"),
    include_str!("../../aifina-store-sqlite/sql/metadata/registers.sql"),
    include_str!("../../aifina-store-sqlite/sql/metadata/guards.sql"),
    include_str!("../../aifina-store-sqlite/sql/metadata/legacy_documents.sql"),
);

/// Tables materialized by the metadata upgrade on an existing baseline.
pub fn is_metadata_table(name: &str) -> bool {
    matches!(
        name,
        "ext_identity_alias"
            | "doc_header"
            | "party_party_version"
            | "info_register_version"
            | "accum_generic_movement"
            | "accum_movement_clock"
            | "accum_generic_month_bucket"
            | "doc_number_sequence"
            | "inv_availability_slot"
            | "calc_accrual_entry"
            | "cst_record"
            | "cst_module_link"
    )
}
pub mod fx_revaluation_tables;
pub mod month_close_tables;
pub mod payroll_tables;
pub mod settlement_tables;
pub mod universal_journal_tables;
pub use fx_revaluation_tables::is_fx_revaluation_table;
pub use month_close_tables::is_month_close_table;
pub use payroll_tables::is_payroll_table;
pub use settlement_tables::is_settlement_table;

pub mod period_tables;
pub mod primary_doc_tables;
pub mod regcloud_tables;

/// OSNO loss pool, AUSN monthly settlement, and PSN patent registry schema.
pub mod ru_regimes_tables;
/// Statutory submission, operator docflows and incoming demands.
pub mod ru_tks_tables;
/// Simplified-tax book and lot journal schema.
pub mod ru_usn_tables;
pub mod ru_vat_tables;
pub mod tax_tables;
pub use ru_regimes_tables::is_ru_regimes_table;
pub use ru_vat_tables::is_ru_vat_table;
