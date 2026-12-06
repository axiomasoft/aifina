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
