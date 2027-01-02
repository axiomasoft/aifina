//! Single-Source Dual-DB Rust Schema Compiler (`PG 19 FORCE RLS` <-> `SQLite 3.54 STRICT`).
//!
//! Generates deterministic PostgreSQL 19.0 and SQLite 3.54+ STRICT migrations from a single
//! declarative [`TableSpec`] manifest (`0` ORM, `0` hand-written `CREATE POLICY` in domain
//! crates, exact `T01..T14` + `fin_entry_seal` parity).

#![forbid(unsafe_code)]

pub mod dual_db_ddl_generator;
pub use erp_sdk_schema_gen::entity_envelope;
pub use erp_sdk_schema_gen::schemas::core::{
    agent_tables, ai_chat_tables, assistant_metering_tables, metadata_tables, reghub_tables,
    sibling_basis,
};
/// Seat licensing shares the product's DDL roles and tenant policies.
pub mod seat_lease_tables {
    use crate::dual_db_ddl_generator::{AifinaDdlHooks, DdlCompilerHooks};
    pub use erp_sdk_schema_gen::schemas::core::seat_lease_tables::{
        SEAT_TABLES, SQLITE, postgres_with_roles,
    };

    /// Generate seat DDL for the roles provisioned by the AiFina cluster bootstrap.
    #[must_use]
    pub fn postgres() -> String {
        postgres_with_roles(&AifinaDdlHooks.pg_role_names(), "aifina_migrator")
    }
}
pub mod promote_ddl;
pub mod release_identifiers;
mod release_parity;
mod released_migrations;
pub mod rls_compiler;
pub mod rls_manifest;
pub mod schemas;

pub use dual_db_ddl_generator::{
    ColumnSemantic, ColumnSpec, DialectScope, DualDbDdlCompiler, IndexSpec, LogicalType,
    MutabilityPolicy, NamedConstraint, PiiColumnMeta, PiiTier, RlsConfig, SchemaGenError,
    SchemaNamespace, SyncClass, TableSpec, classify_table_namespace, validate_pg18_compat,
    validate_plugin_ddl, validate_sqlite_text_json_only, validate_strict_namespace,
};
pub use released_migrations::check_migrations;
pub use rls_compiler::{
    RlsCompiledArtifact, compile_all_pg19_migration, compile_all_sqlite_migration,
    compile_pg19_rls_block, emit_all_migrations,
};
pub use rls_manifest::{
    DialectParityReport, RlsTableCategory, SyncOwner, SyncTableEntry, baseline_table_specs,
    classify_sync_owner, extract_compiled_table_names, global_catalog_table_names,
    is_secret_or_local_derived, reconcile_dialect_tables, shared_nullable_org_table_names,
    sync_registry, tenant_scoped_table_names, wire_sync_class_tag, worm_table_names,
};
pub use schemas::{
    SchemaModule, SchemaRegistry, baseline_schema_registry, compose_baseline_specs,
    core::banking::{AXIOMA_BANKING_TABLES, AxiomaBankingSchema},
    core::edo::{AXIOMA_EDO_TABLES, AxiomaEdoSchema},
    core::integrations::{AxiomaIntegrationsSchema, INTEGRATIONS_TABLES},
    core::pinning_and_cas::{BitemporalPackPinSchema, LeakFreeCasSchema},
    core::sync::{AxiomaSyncSchema, PG_SYNC_TABLES, SQLITE_SYNC_TABLES},
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-schema-gen";

pub mod analytics_tables;
pub mod archive_tables;
pub mod asset_tables;
pub use rls_manifest::ai_chat_tables;
pub mod bank_statement_tables;
pub mod bank_tables;
pub mod budget_version_tables;
pub mod catering_tables;
mod coa_dimensions_tables;
pub mod construction_tables;
pub mod edo_tables;
pub mod finbridge_tables;
pub mod holding_tables;
pub mod lease_tables;
pub mod legal_tables;
pub mod sdk_domain_tables;
pub mod seller_report_tables;

pub use coa_dimensions_tables::is_coa_dimensions_table;

/// Metadata constraints, indexes and compatibility view for pg.
pub const METADATA_PG_GUARDS: &str = concat!(
    include_str!("../sql/pg/metadata/catalogs.sql"),
    include_str!("../sql/pg/metadata/registers.sql"),
    include_str!("../sql/pg/metadata/guards.sql"),
    include_str!("../sql/pg/metadata/legacy_documents.sql"),
);

/// Metadata constraints, indexes and compatibility view for sqlite.
pub const METADATA_SQLITE_GUARDS: &str = concat!(
    include_str!("../sql/sqlite/metadata/catalogs.sql"),
    include_str!("../sql/sqlite/metadata/registers.sql"),
    include_str!("../sql/sqlite/metadata/guards.sql"),
    include_str!("../sql/sqlite/metadata/legacy_documents.sql"),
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
            | "cst_entity_def"
            | "cst_field_def"
            | "cst_lines"
            | "cst_ref_edges"
            | "cst_reg_movements"
            | "studio_schema_revision"
            | "studio_index_job"
            | "studio_schema_head"
            | "studio_promote_run"
            | "ext_physical_name_map"
    )
}
pub mod fx_revaluation_tables;
pub mod migration_tables;
pub mod month_close_history_tables;
pub mod month_close_tables;
pub mod onboarding_tables;
pub mod payroll_tables;
pub mod settlement_tables;
pub mod stock_tables;
pub mod universal_journal_tables;
pub use fx_revaluation_tables::is_fx_revaluation_table;
pub use month_close_tables::is_month_close_table;
pub use payroll_tables::is_payroll_table;
pub use settlement_tables::is_settlement_table;

pub mod period_tables;
pub mod primary_doc_tables;
pub mod regcloud_tables;
pub mod scenario_tables;

/// OSNO loss pool, AUSN monthly settlement, and PSN patent registry schema.
pub mod ru_regimes_tables;
/// Append-only receipt history and discrepancy records for TKS submissions (`J25a`).
pub mod ru_tks_receipt_history_tables;
/// Statutory submission, operator docflows and incoming demands.
pub mod ru_tks_tables;
/// Simplified-tax book and lot journal schema.
pub mod ru_usn_tables;
pub mod ru_vat_tables;
pub mod tax_tables;
pub use ru_regimes_tables::is_ru_regimes_table;
pub use ru_vat_tables::is_ru_vat_table;

#[cfg(test)]
mod studio_tests {
    use super::*;
    #[test]
    fn studio_schema_baseline_dual_db_ddl_test() -> Result<(), Box<dyn std::error::Error>> {
        let specs = baseline_table_specs();
        for name in [
            "studio_schema_revision",
            "studio_schema_head",
            "cst_entity_def",
            "cst_field_def",
            "cst_record",
            "cst_lines",
            "cst_ref_edges",
            "cst_reg_movements",
            "cst_module_link",
        ] {
            let spec = specs.iter().find(|s| s.name == name).ok_or(name)?;
            assert!(is_metadata_table(name));
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'"
            )));
            assert!(sqlite.contains("STRICT"));
            match name {
                "studio_schema_revision" => {
                    assert!(pg.contains("BEFORE UPDATE OR DELETE"));
                    assert!(sqlite.contains("BEFORE UPDATE") && sqlite.contains("BEFORE DELETE"));
                }
                "studio_schema_head" => {
                    assert_eq!(spec.primary_key, ["org_id", "is_sandbox", "module_key"]);
                    for ddl in [&pg, &sqlite] {
                        assert!(ddl.contains("REFERENCES studio_schema_revision(org_id,is_sandbox,module_key,revision_id)"));
                        assert!(ddl.contains("generation > 0"));
                    }
                }
                "cst_module_link" => assert!(spec.indexes.iter().any(|i| i.unique
                    && i.columns
                        == [
                            "org_id",
                            "is_sandbox",
                            "source_entity",
                            "source_id",
                            "link_name"
                        ])),
                _ => (),
            }
        }
        Ok(())
    }
}

pub mod sibling_replay;
