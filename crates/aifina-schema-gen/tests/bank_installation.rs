//! Keep store upgrades and the initial bank schema aligned with the tenant key contract.
use aifina_schema_gen::{DualDbDdlCompiler, bank_tables};

#[test]
fn bank_keys_and_installation_paths() -> Result<(), Box<dyn std::error::Error>> {
    let specs = bank_tables::store_tables();
    for (name, keys) in [
        (
            "bnk_statement_import",
            &["bnk_import_account_id_uq", "bnk_import_source_uq"][..],
        ),
        (
            "bnk_statement_tx",
            &["bnk_tx_slot_uq", "bnk_tx_provider_uq", "bnk_tx_rail_uq"][..],
        ),
        ("bnk_daily_balance", &["bnk_daily_date_uq"][..]),
        ("bnk_cat_rule", &["bnk_cat_rule_code_uq"][..]),
        ("bnk_payment_order_58n", &[][..]),
    ] {
        let table = specs.iter().find(|t| t.name == name).ok_or(name)?;
        assert_eq!(table.primary_key, ["org_id", "id"]);
        for (ddl, upgrade, baseline) in [
            (
                DualDbDdlCompiler::compile_pg19(table)?,
                include_str!("../../aifina-store-pg/sql/treasury/bank.sql"),
                include_str!(
                    "../../../migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"
                ),
            ),
            (
                DualDbDdlCompiler::compile_sqlite_strict(table)?,
                include_str!("../../aifina-store-sqlite/sql/treasury/bank.sql"),
                include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
            ),
        ] {
            // The SDK's newer SQLite ULID guard is separate from the deployed key contract.
            let start = ddl.lines().next().ok_or("missing table")?;
            for sql in [ddl.as_str(), upgrade, baseline] {
                let body = sql.split_once(start).ok_or(name)?.1;
                let table = body
                    .split("CREATE TABLE IF NOT EXISTS")
                    .next()
                    .ok_or(name)?;
                assert!(table.contains("PRIMARY KEY (org_id, id)"), "{name}");
                for index in keys {
                    assert!(table.contains(&format!("CREATE UNIQUE INDEX IF NOT EXISTS {index} ")));
                }
                assert_eq!(table.contains("FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT"),name!="bnk_cat_rule");
                if name == "bnk_statement_tx" {
                    assert!(table.contains(
                        "WHERE (provider_tx_id IS NOT NULL AND NOT provider_tx_id_mutable)"
                    ));
                    assert!(table.contains("WHERE (sbp_trx_id IS NOT NULL)"));
                    assert!(table.contains("FOREIGN KEY (org_id, account_id, import_id) REFERENCES bnk_statement_import (org_id, account_id, id)"));
                }
            }
        }
    }
    Ok(())
}
