use super::*;
use crate::DualDbDdlCompiler;

#[test]
fn attendance_schema_parity() {
    let expected = [
        (
            "seam_attendance_inbox",
            vec![
                "org_id, external_batch_uuid",
                "org_id, period_month, half_month_scope, revision_no",
            ],
        ),
        (
            "pay_timesheet_t13",
            vec!["org_id, employment_id, work_date, revision_no"],
        ),
        (
            "pay_retro_recalc_queue",
            vec!["org_id, inbox_id, employment_id"],
        ),
    ];
    let tables = new_tables();
    for (name, keys) in expected {
        let matches: Vec<_> = tables.iter().filter(|t| t.name == name).collect();
        assert_eq!(matches.len(), 1);
        let t = matches[0];
        assert!(is_payroll_table(name));
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(t).expect("SQLite DDL");
        let pg = DualDbDdlCompiler::compile_pg19(t).expect("Postgres DDL");
        assert!(sqlite.contains(") STRICT;"));
        let personal = name != "seam_attendance_inbox";
        let scope = if personal {
            "'direction_id', 'is_sensitive'"
        } else {
            "NULL, NULL"
        };
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id', {scope},"
        )));
        let fks: &[(&str, &str)] = if personal {
            &[
                ("inbox_id", "seam_attendance_inbox"),
                ("employment_id", "hr_employment"),
                ("direction_id", "ref_direction"),
            ]
        } else {
            &[
                ("posting_entry_id", "fin_journal_entry"),
                ("obligation_id", "tax_obligation"),
            ]
        };
        for ddl in [&pg, &sqlite] {
            assert!(ddl.contains("PRIMARY KEY (org_id, id)"));
            assert_eq!(ddl.matches("CREATE UNIQUE INDEX").count(), keys.len());
            for key in &keys {
                assert!(ddl.contains(&format!("{name} ({key});")));
            }
            assert_eq!(ddl.matches("FOREIGN KEY").count(), fks.len());
            for (column, target) in fks {
                assert!(ddl.contains(&format!(
                    "FOREIGN KEY (org_id, {column}) REFERENCES {target} (org_id, id)"
                )));
            }
        }
    }
    let installer = include_str!(
        "../../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
    );
    for clause in [
        "ALTER TABLE %s FORCE ROW LEVEL SECURITY",
        "axg_tenant ON %s AS RESTRICTIVE FOR ALL TO axioma_app",
        "axg_scope_select ON %s AS PERMISSIVE FOR SELECT TO axioma_app",
    ] {
        assert!(installer.contains(clause));
    }
}
