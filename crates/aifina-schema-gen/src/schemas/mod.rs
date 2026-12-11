//! Composable domain `SchemaModule` registry (`schemas/core`, `schemas/holding`, `schemas/packs/*`).

pub mod core;
pub mod holding;
pub mod packs;
#[cfg(test)]
mod tests;

use crate::dual_db_ddl_generator::{SchemaNamespace, TableSpec};

/// Composable single-source schema unit contributed by a domain, holding, or country pack crate.
pub trait SchemaModule: Send + Sync {
    /// Stable module identifier (e.g. `"core.sync"`, `"holding"`, `"packs.ru"`).
    fn module_id(&self) -> &'static str;

    /// Clean Core namespace ownership of this module.
    fn namespace(&self) -> SchemaNamespace;

    /// Dependency-ordered [`TableSpec`] definitions contributed by this module.
    fn tables(&self) -> Vec<TableSpec>;

    /// Applies this module onto the accumulated catalog (supports in-place augmentations).
    fn apply_to(&self, specs: &mut Vec<TableSpec>) {
        specs.extend(self.tables());
    }
}

/// Ordered registry composing independent [`SchemaModule`] instances into one deterministic catalog.
#[derive(Default)]
pub struct SchemaRegistry {
    modules: Vec<Box<dyn SchemaModule>>,
}

impl SchemaRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a [`SchemaModule`] preserving registration dependency order.
    pub fn register<M: SchemaModule + 'static>(&mut self, module: M) -> &mut Self {
        self.modules.push(Box::new(module));
        self
    }

    /// Returns registered module identifiers in registration order.
    #[must_use]
    pub fn module_ids(&self) -> Vec<&'static str> {
        self.modules.iter().map(|m| m.module_id()).collect()
    }

    /// Composes all registered modules into a single ordered [`TableSpec`] vector.
    #[must_use]
    pub fn compose(&self) -> Vec<TableSpec> {
        let mut out = Vec::new();
        for module in &self.modules {
            module.apply_to(&mut out);
        }
        out
    }
}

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
        .register(core::banking::AxiomaBankingSchema);
    reg
}

/// Composes the full baseline table list through [`baseline_schema_registry`].
#[must_use]
pub fn compose_baseline_specs() -> Vec<TableSpec> {
    baseline_schema_registry().compose()
}
