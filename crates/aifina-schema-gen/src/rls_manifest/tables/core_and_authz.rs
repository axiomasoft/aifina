use super::*;

pub(in super::super) fn core_and_authz_tables() -> Vec<TableSpec> {
    axioma_schema_gen::schemas::core::axioma_core_tables()
}
