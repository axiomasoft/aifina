//! Composable domain `SchemaModule` registry (`schemas/core`, `schemas/holding`, `schemas/packs/*`),
//! re-exporting [`SchemaModule`] and [`SchemaRegistry`] from [`erp_sdk_schema_gen::schemas`].

pub mod core;
pub mod holding;
pub mod packs;
#[cfg(test)]
mod tests;

use crate::dual_db_ddl_generator::TableSpec;

pub use erp_sdk_schema_gen::schemas::{SchemaModule, SchemaRegistry};

/// Builds the full AiFina 2.0 baseline [`SchemaRegistry`] from composable domain modules.
#[must_use]
pub fn baseline_schema_registry() -> SchemaRegistry {
    let mut reg = SchemaRegistry::new();
    reg.register(core::CoreFoundationSchema)
        .register(packs::ru::PackRuSchemaModule)
        .register(core::CoreOperationsSchema)
        .register(holding::HoldingSchemaModule)
        .register(core::CorePlatformExtensionsSchema)
        .register(core::sync::AxiomaSyncSchema)
        .register(core::pinning_and_cas::BitemporalPackPinSchema)
        .register(core::pinning_and_cas::LeakFreeCasSchema)
        .register(core::multi_country::MultiCountrySchema)
        .register(core::integrations::AxiomaIntegrationsSchema)
        .register(core::edo::AxiomaEdoSchema)
        .register(core::banking::AxiomaBankingSchema)
        .register(crate::entity_envelope::ExtensionIsolationSchema);
    reg
}

/// Composes the full baseline table list through [`baseline_schema_registry`].
#[must_use]
pub fn compose_baseline_specs() -> Vec<TableSpec> {
    baseline_schema_registry().compose()
}
