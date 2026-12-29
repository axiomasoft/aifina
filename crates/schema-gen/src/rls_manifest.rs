//! Declarative single-source manifest of all AiFina 2.0 SDK baseline tables (`DDL 01 §2.2-2.3`).
//!
//! Splits table definitions into focused domain builders and exposes
//! deterministic category queries for `aifina-ci` (`C01..C08` and `M01..M14`).

/// Baseline sync-class registry bound to AiFina's `baseline_table_specs()`.
pub mod sync_registry {
    pub use erp_sdk_schema_gen::sync_registry::*;

    /// Returns the baseline sync registry bound to AiFina's `baseline_table_specs()`.
    #[must_use]
    pub fn sync_registry() -> Vec<SyncTableEntry> {
        erp_sdk_schema_gen::sync_registry::sync_registry(&super::baseline_table_specs())
    }

    /// Reconciles dialect tables bound to AiFina's `baseline_table_specs()`.
    #[must_use]
    pub fn reconcile_dialect_tables() -> DialectParityReport {
        erp_sdk_schema_gen::sync_registry::reconcile_dialect_tables(
            &super::baseline_table_specs(),
        )
    }
}
pub(crate) mod tables;
pub use crate::ai_chat_tables::tables as ai_chat_tables;
pub use sync_registry::{
    DialectParityReport, SyncOwner, SyncTableEntry, classify_sync_owner,
    extract_compiled_table_names, is_secret_or_local_derived, reconcile_dialect_tables,
    sync_registry, wire_sync_class_tag,
};

use crate::dual_db_ddl_generator::{DialectScope, TableSpec};

/// High-level RLS classification of a baseline table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RlsTableCategory {
    /// Strict tenant-scoped table (`ENABLE + FORCE RLS` via `axioma.install_paired_force_rls`).
    TenantScoped,
    /// Shared nullable-org catalog (`org_id IS NULL` global reads + own non-null tenant writes).
    SharedNullableOrg,
    /// Global read-only catalog (`GRANT SELECT` only to `axioma_app, axioma_ledger_guard`).
    GlobalCatalog,
}

/// Returns the complete ordered list of AiFina 2.0 SDK baseline [`TableSpec`] definitions,
/// composed from modular domain [`crate::SchemaModule`]s (`schemas/core`, `schemas/holding`, `schemas/packs/*`).
///
/// Order respects FK dependencies (`ref_currency` before `core_organization`, `fin_entry_seal`
/// before `fin_journal_entry`).
#[must_use]
pub fn baseline_table_specs() -> Vec<TableSpec> {
    crate::schemas::compose_baseline_specs()
}

/// Catalog immediately preceding the RU VAT 2026 operational tables (exact P4.1 baseline for upgrades).
#[must_use]
pub fn pre_ru_vat_table_specs() -> Vec<TableSpec> {
    let mut specs = pre_tax_table_specs();
    crate::tax_tables::extend(&mut specs);
    specs
}

/// Catalog immediately preceding the universal tax tables, for migrations and upgrade fixtures.
pub fn pre_tax_table_specs() -> Vec<TableSpec> {
    let mut specs = Vec::with_capacity(96);
    specs.extend(tables::core_and_authz_tables());
    specs.extend(tables::party_doc_ext_imp_tables());
    specs.extend(tables::ref_rpt_sys_tables());
    specs.extend(tables::ledger_tables());
    specs.extend(tables::tax_tables());
    specs.extend(tables::queues_and_regcontent_tables());
    crate::metadata_tables::extend(&mut specs);
    crate::coa_dimensions_tables::extend(&mut specs);
    crate::universal_journal_tables::extend(&mut specs);
    crate::settlement_tables::extend(&mut specs);
    crate::fx_revaluation_tables::extend(&mut specs);
    crate::month_close_tables::extend(&mut specs);
    crate::payroll_tables::extend(&mut specs);
    specs
}

/// Classifies a [`TableSpec`] into its [`RlsTableCategory`].
#[must_use]
pub const fn classify_table(spec: &TableSpec) -> RlsTableCategory {
    if spec.rls.shared_nullable_org {
        RlsTableCategory::SharedNullableOrg
    } else if spec.rls.tenant_scoped {
        RlsTableCategory::TenantScoped
    } else {
        RlsTableCategory::GlobalCatalog
    }
}

/// Returns all strictly tenant-scoped PostgreSQL table names (including `core_organization`).
#[must_use]
pub fn tenant_scoped_table_names() -> Vec<&'static str> {
    baseline_table_specs()
        .into_iter()
        .filter(|t| t.dialect_scope != DialectScope::SqliteOnly && t.rls.tenant_scoped)
        .map(|t| t.name)
        .collect()
}

/// Returns all shared nullable-org table names (`authz_role`, `authz_policy`, `authz_sod_rule`, `ext_field_def`).
#[must_use]
pub fn shared_nullable_org_table_names() -> Vec<&'static str> {
    baseline_table_specs()
        .into_iter()
        .filter(|t| t.dialect_scope != DialectScope::SqliteOnly && t.rls.shared_nullable_org)
        .map(|t| t.name)
        .collect()
}

/// Returns all global read-only catalog PostgreSQL table names.
#[must_use]
pub fn global_catalog_table_names() -> Vec<&'static str> {
    baseline_table_specs()
        .into_iter()
        .filter(|t| {
            t.dialect_scope != DialectScope::SqliteOnly
                && !t.rls.tenant_scoped
                && !t.rls.shared_nullable_org
        })
        .map(|t| t.name)
        .collect()
}

/// Returns all WORM append-only table names (`AppendOnlyWorm` and `DeferredSealHeader`).
#[must_use]
pub fn worm_table_names() -> Vec<&'static str> {
    baseline_table_specs()
        .into_iter()
        .filter(|t| t.mutability.is_append_only())
        .map(|t| t.name)
        .collect()
}

pub(crate) fn legacy_tax_catalogs() -> Vec<TableSpec> {
    tables::tax_tables()
        .into_iter()
        .filter(|t| matches!(t.name, "tax_regime" | "tax_rule"))
        .collect()
}

/// Account-scoped licensing tables sharing the tenant fence across organizations.
pub const SEAT_TABLES: [&str; 3] = ["lic_seat_pools", "lic_seat_leases", "lic_seat_audit_log"];
