use super::*;
use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

#[test]
fn settlement_schema_parity() -> Result<(), SchemaGenError> {
    let pg = include_str!(
        "../../../../../../../migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"
    );
    let deployed = include_str!(
        "../../../../../../../infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql"
    );
    let sqlite =
        include_str!("../../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
    let installer = include_str!(
        "../../../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
    );
    for s in [
        "ENABLE ROW LEVEL SECURITY",
        "FORCE ROW LEVEL SECURITY",
        "FOR SELECT TO axioma_app",
        "FOR INSERT TO axioma_app",
    ] {
        assert!(installer.contains(s), "missing installer clause: {s}");
    }
    assert_eq!(pg, deployed);
    let (specs, upg) = (baseline_table_specs(), new_tables());
    let checks: [(&str, bool, &[&str]); 4] = [
        (
            NAMES[0],
            true,
            &[
                "(org_id, register_id, leg_kind)",
                "REFERENCES pay_calc_register (org_id, id)",
                "REFERENCES fin_journal_entry (org_id, id)",
            ],
        ),
        (
            NAMES[1],
            false,
            &[
                "(org_id, person_id, writ_number)",
                "REFERENCES party_party (org_id, id)",
                "CHECK ((share_bps IS NULL) <> (fixed_pm_multiple_nano IS NULL))",
                "CHECK (priority_queue > 1 OR NOT preserve_subsistence_pm)",
            ],
        ),
        (
            NAMES[2],
            true,
            &[
                "(org_id, garnishment_order_id, tranche_id)",
                "REFERENCES pay_garnishment_order (org_id, id)",
                "REFERENCES hr_pay_period_tranche (org_id, id)",
            ],
        ),
        (
            NAMES[3],
            false,
            &[
                "(org_id, tranche_id, income_code_20)",
                "REFERENCES hr_pay_period_tranche (org_id, id)",
                "CHECK ((withheld_minor = 0 AND field_24_vzs IS NULL) OR (withheld_minor > 0 AND field_24_vzs IS NOT NULL))",
                "CHECK ((remitted_payment_order_id IS NULL) = (remitted_on IS NULL))",
            ],
        ),
    ];
    for (name, worm, reqs) in checks {
        let t = upg.iter().find(|t| t.name == name).expect("upgrade table");
        assert!(is_payroll_table(name) && specs.contains(t) && t.primary_key == ["org_id", "id"]);
        let p = DualDbDdlCompiler::compile_pg19(t)?;
        let s = DualDbDdlCompiler::compile_sqlite_strict(t)?;
        assert!(pg.contains(p.trim()) && sqlite.contains(s.trim()) && s.contains(") STRICT;"));
        assert!(p.contains(&format!("install_paired_force_rls('public', '{name}', 'org_id', 'direction_id', 'is_sensitive', {worm}, false, false)")));
        assert!(!worm || s.contains("ERR_WORM_IMMUTABLE"));
        for ddl in [&p, &s] {
            assert!(ddl.contains("CREATE UNIQUE INDEX"));
            assert!(
                ddl.contains("FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id)")
            );
            assert!(ddl.contains(
                "FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id)"
            ));
            for needle in reqs {
                assert!(ddl.contains(needle), "{name} missing {needle}");
            }
        }
    }
    Ok(())
}
