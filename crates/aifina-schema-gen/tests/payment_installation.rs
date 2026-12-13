//! Keep the generated payment table identical across upgrade and bootstrap paths.
use aifina_schema_gen::{DualDbDdlCompiler, bank_tables};

#[test]
fn payment_table_matches_all_installers() -> Result<(), Box<dyn std::error::Error>> {
    let table = bank_tables::store_tables()
        .into_iter()
        .find(|t| t.name == "bnk_payment_order_58n")
        .ok_or("missing payment table")?;
    let pg = DualDbDdlCompiler::compile_pg19(&table)?;
    let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&table)?;
    for (ddl, paths) in [
        (
            pg,
            &[
                include_str!("../../aifina-store-pg/sql/treasury/bank.sql"),
                include_str!(
                    "../../../migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"
                ),
                include_str!(
                    "../../../infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql"
                ),
            ][..],
        ),
        (
            sqlite,
            &[
                include_str!("../../aifina-store-sqlite/sql/treasury/bank.sql"),
                include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
            ][..],
        ),
    ] {
        let (create, _) = ddl.split_once(';').ok_or("missing table terminator")?;
        for installed in paths {
            assert_eq!(installed.matches(&format!("{create};")).count(), 1);
        }
    }
    Ok(())
}
