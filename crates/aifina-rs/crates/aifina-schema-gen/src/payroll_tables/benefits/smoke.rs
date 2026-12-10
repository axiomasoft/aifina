use super::*;
use crate::{DualDbDdlCompiler, SchemaGenError};

#[test]
fn benefit_tables_in_both_dialects() -> Result<(), SchemaGenError> {
    let pg = include_str!(
        "../../../../../../../migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"
    );
    let lite =
        include_str!("../../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
    for (name, key) in NAMES.into_iter().zip([
        "org_id, employment_id, year_start, source_id",
        "org_id, external_eln_id",
        "org_id, external_message_id",
        "org_id, employment_id, period_month, revision",
        "org_id, id",
    ]) {
        let t = new_tables()
            .into_iter()
            .find(|t| t.name == name)
            .expect("upgrade table");
        assert!(is_payroll_table(name));
        let p = DualDbDdlCompiler::compile_pg19(&t)?;
        let s = DualDbDdlCompiler::compile_sqlite_strict(&t)?;
        assert!(pg.contains(p.trim()) && lite.contains(s.trim()));
        assert!(s.contains(") STRICT;"));
        assert!(p.contains(&format!(
            "install_paired_force_rls('public', '{name}', 'org_id', 'direction_id', 'is_sensitive'"
        )));
        for ddl in [s, p] {
            assert!(ddl.contains(foreign_keys(name)));
            if name == "pay_earnings_posting" {
                assert!(ddl.contains(&format!("PRIMARY KEY ({key})")));
            } else {
                assert!(
                    ddl.contains("CREATE UNIQUE INDEX") && ddl.contains(&format!("{name} ({key})"))
                );
            }
        }
        if matches!(name, "pay_sedo_message_log" | "pay_earnings_posting") {
            assert!(matches!(t.mutability, Policy::AppendOnlyWorm));
        }
    }
    for upgrade in [
        include_str!("../../../../aifina-store-pg/src/adapters/month_close/mod.rs"),
        include_str!("../../../../aifina-store-sqlite/src/adapters/month_close/mod.rs"),
    ] {
        assert!(upgrade.contains("chain(payroll_tables::new_tables())"));
    }
    Ok(())
}
