use super::*;

pub(in super::super) fn core_and_authz_tables() -> Vec<TableSpec> {
    erp_sdk_schema_gen::schemas::core::axioma_core_tables()
}
