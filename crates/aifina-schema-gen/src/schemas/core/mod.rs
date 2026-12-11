//! Core SDK [`SchemaModule`] definitions (`core.foundation`, `core.operations`, `core.sync`,
//! `core.pack_pinning`, `core.cas`, `core.multi_country`, `core.axioma_integrations`, `core.axioma_edo`, `core.axioma_banking`).

pub mod banking;
pub mod edo;
pub mod integrations;
pub mod multi_country;
pub mod pinning_and_cas;
pub mod sync;

use super::SchemaModule;
use crate::dual_db_ddl_generator::{SchemaNamespace, TableSpec};

/// Core foundation tables preceding country pack operational tables (pre-RU-VAT baseline).
pub struct CoreFoundationSchema;

impl SchemaModule for CoreFoundationSchema {
    fn module_id(&self) -> &'static str {
        "core.foundation"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        crate::rls_manifest::pre_ru_vat_table_specs()
    }
}

/// Core operational SDK tables (regcloud, treasury/bank, primary docs, EDO, archive, assets,
/// leases, analytics, studio metadata, migration, stock, agents, legal, finbridge, verticals).
pub struct CoreOperationsSchema;

impl SchemaModule for CoreOperationsSchema {
    fn module_id(&self) -> &'static str {
        "core.operations"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        let mut specs = Vec::new();
        self.apply_to(&mut specs);
        specs
    }

    fn apply_to(&self, specs: &mut Vec<TableSpec>) {
        specs.extend(crate::regcloud_tables::tables());
        specs.extend(crate::bank_tables::store_tables());
        specs.extend(crate::primary_doc_tables::tables());
        specs.extend(crate::edo_tables::tables());
        specs.extend(crate::archive_tables::tables());
        specs.extend(crate::asset_tables::tables());
        specs.extend(crate::lease_tables::tables());
        crate::analytics_tables::extend(specs);
        crate::metadata_tables::studio::extend(specs);
        specs.extend(crate::migration_tables::tables());
        specs.extend(crate::stock_tables::tables());
        specs.extend(crate::agent_tables::tables());
        specs.extend(crate::legal_tables::tables());
        specs.extend(crate::finbridge_tables::tables());
        specs.extend(crate::catering_tables::tables());
        specs.extend(crate::seller_report_tables::tables());
        specs.extend(crate::construction_tables::tables());
    }
}

/// Platform registry & extension tables (`reghub`).
pub struct CorePlatformExtensionsSchema;

impl SchemaModule for CorePlatformExtensionsSchema {
    fn module_id(&self) -> &'static str {
        "core.platform_extensions"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Extension
    }

    fn tables(&self) -> Vec<TableSpec> {
        crate::reghub_tables::tables()
    }
}
