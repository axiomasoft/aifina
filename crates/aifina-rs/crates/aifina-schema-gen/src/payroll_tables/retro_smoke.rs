use super::*;
use crate::{DualDbDdlCompiler, baseline_table_specs};

#[test]
fn payroll_retro_schema_parity() {
    let pg = include_str!(
        "../../../../../../migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"
    );
    let sqlite =
        include_str!("../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
    let installer = include_str!(
        "../../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
    );
    assert!(installer.contains("ALTER TABLE %s FORCE ROW LEVEL SECURITY"));
    assert!(installer.contains("axg_scope_select ON %s AS PERMISSIVE FOR SELECT TO axioma_app"));
    for name in retro::NAMES.into_iter().chain([
        "pay_calc_register",
        "pay_timesheet_t13",
        "pay_retro_recalc_queue",
    ]) {
        let t = new_tables()
            .into_iter()
            .find(|t| t.name == name)
            .expect("payroll installer table");
        assert_eq!(
            baseline_table_specs()
                .iter()
                .filter(|t| t.name == name)
                .count(),
            1
        );
        assert!(is_payroll_table(name));
        let p = DualDbDdlCompiler::compile_pg19(&t).expect("Postgres DDL");
        let s = DualDbDdlCompiler::compile_sqlite_strict(&t).expect("SQLite DDL");
        assert!(
            pg.contains(p.trim()) && sqlite.contains(s.trim()),
            "{name} baseline"
        );
        if retro::NAMES.contains(&name) {
            assert!(s.contains(") STRICT;"));
            assert!(p.contains(&format!("install_paired_force_rls('public', '{name}', 'org_id', 'direction_id', 'is_sensitive'")));
            for ddl in [s, p] {
                assert!(ddl.contains(
                    "FOREIGN KEY (org_id, employment_id) REFERENCES hr_employment (org_id, id)"
                ));
                assert!(ddl.contains("PRIMARY KEY (org_id, id)"));
                if name == "pay_time_claim_day" {
                    assert!(ddl.contains("pay_time_claim_day (org_id, employment_id, work_date)"));
                }
                if name == "hr_pay_period_tranche" {
                    assert!(ddl.contains(
                        "FOREIGN KEY (org_id, consent_id) REFERENCES pay_employee_kedo_consent"
                    ));
                }
            }
        }
    }
}
