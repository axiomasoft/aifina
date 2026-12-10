use super::*;
use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

#[test]
fn occupancy_schema_parity() -> Result<(), SchemaGenError> {
    let tables = baseline_table_specs();
    let matches: Vec<_> = tables
        .iter()
        .filter(|t| t.name == "hr_position_occupancy")
        .collect();
    assert_eq!(matches.len(), 1);
    assert_eq!(
        new_tables()
            .iter()
            .filter(|t| t.name == "hr_position_occupancy")
            .count(),
        1
    );
    let t = matches[0];
    assert!(is_payroll_table(t.name));
    let pg = DualDbDdlCompiler::compile_pg19(t)?;
    let sqlite = DualDbDdlCompiler::compile_sqlite_strict(t)?;
    for ddl in [&pg, &sqlite] {
        assert!(
            ddl.contains(
                "FOREIGN KEY (org_id, employment_id) REFERENCES hr_employment (org_id, id)"
            )
        );
        assert!(ddl.contains(
            "FOREIGN KEY (org_id, staffing_slot_id) REFERENCES hr_staffing_slot (org_id, id)"
        ));
        assert!(ddl.contains("superseded_by_id IS NULL"));
    }
    assert!(pg.contains(
        "install_paired_force_rls('public', 'hr_position_occupancy', 'org_id', 'direction_id'"
    ));
    assert!(pg.contains("EXCLUDE USING gist (org_id WITH =, employment_id WITH =, staffing_slot_id WITH =, daterange("));
    assert!(pg.contains("'[)') WITH &&) WHERE (superseded_by_id IS NULL)"));
    assert!(sqlite.contains(") STRICT;"));
    assert!(sqlite.contains(
        "e.employment_id = NEW.employment_id AND e.staffing_slot_id = NEW.staffing_slot_id"
    ));
    assert!(sqlite.contains("NEW.valid_from < e.valid_to"));
    assert!(sqlite.contains("e.valid_from < NEW.valid_to"));
    assert!(sqlite.contains("ERR_TEMPORAL_OVERLAP: 23P01"));

    let installer = include_str!(
        "../../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
    );
    for clause in [
        "ALTER TABLE %s FORCE ROW LEVEL SECURITY",
        "AS RESTRICTIVE FOR ALL TO axioma_app",
        "AS PERMISSIVE FOR SELECT TO axioma_app",
    ] {
        assert!(installer.contains(clause));
    }
    for (ddl, guards, baseline, upgrade, compiler_call, guard_name, cdc_marker) in [
        (
            &pg,
            PG_GUARDS,
            include_str!(
                "../../../../../../migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"
            ),
            include_str!("../../../aifina-store-pg/src/adapters/month_close/mod.rs"),
            "DualDbDdlCompiler::compile_pg19",
            "payroll_tables::PG_GUARDS",
            "ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL",
        ),
        (
            &sqlite,
            SQLITE_GUARDS,
            include_str!("../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
            include_str!("../../../aifina-store-sqlite/src/adapters/month_close/mod.rs"),
            "DualDbDdlCompiler::compile_sqlite_strict",
            "payroll_tables::SQLITE_GUARDS",
            "install_cdc_if_enabled",
        ),
    ] {
        assert!(baseline.contains(ddl.trim()));
        assert!(baseline.contains(guards));
        let (_, upgrade_body) = upgrade
            .split_once("fn apply_month_close_migration")
            .expect("apply_month_close_migration installer");
        assert!(upgrade_body.contains("chain(payroll_tables::new_tables())"));
        assert!(upgrade_body.contains(compiler_call));
        assert!(upgrade_body.contains(guard_name));
        assert!(upgrade_body.contains(cdc_marker));
    }
    Ok(())
}
