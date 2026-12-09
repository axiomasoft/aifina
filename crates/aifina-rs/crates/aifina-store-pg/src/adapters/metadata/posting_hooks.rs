//! Execute the shared dispatcher on the connection borrowed from TenantTx.
pub(super) use aifina_store_sqlite::adapters::metadata::posting_hooks::post;

#[cfg(test)]
mod tests {
    #[test]
    fn posting_hook_activations_have_paired_pg_rls() {
        let baseline = include_str!(
            "../../../../../../../migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"
        );
        for table in [
            "ext_plugin_org",
            "doc_header",
            "cst_module_link",
            "fin_account_version",
        ] {
            assert!(baseline.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{table}', 'org_id'"
            )));
        }
        assert!(
            include_str!("../../../sql/queries/metadata/period_gate.sql").contains("FOR SHARE")
        );
    }
}
