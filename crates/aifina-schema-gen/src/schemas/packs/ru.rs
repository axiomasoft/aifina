//! Russia localization pack [`SchemaModule`] (`ru_vat`, `ru_usn`, `ru_regimes`, `ru_tks`).

use crate::dual_db_ddl_generator::{SchemaNamespace, TableSpec};
use crate::schemas::SchemaModule;

/// Composable RU country-pack schema module.
pub struct PackRuSchemaModule;

impl SchemaModule for PackRuSchemaModule {
    fn module_id(&self) -> &'static str {
        "packs.ru"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::AtcpPack
    }

    fn tables(&self) -> Vec<TableSpec> {
        let mut specs = Vec::new();
        crate::ru_vat_tables::extend(&mut specs);
        specs.extend(crate::ru_usn_tables::tables());
        specs.extend(crate::ru_regimes_tables::tables());
        specs.extend(crate::ru_tks_tables::tables());
        specs
    }
}
