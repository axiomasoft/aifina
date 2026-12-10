use super::*;
use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

#[test]
fn payroll_tax_schema_parity() -> Result<(), SchemaGenError> {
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
    for statement in [
        "ENABLE ROW LEVEL SECURITY",
        "FORCE ROW LEVEL SECURITY",
        "FOR SELECT TO axioma_app",
        "FOR INSERT TO axioma_app",
    ] {
        assert!(installer.contains(statement));
    }
    assert_eq!(pg, deployed);
    let specs = baseline_table_specs();
    for (name, suffix) in
        NAMES
            .into_iter()
            .zip(["kbk", "kbk, entitlement_month, base_group", "bucket"])
    {
        let t = new_tables()
            .into_iter()
            .find(|t| t.name == name)
            .expect("upgrade table");
        assert!(is_payroll_table(name) && specs.contains(&t));
        assert!(t.columns.iter().all(|c| !c.nullable));
        let fields = match name {
            "pay_ndfl_ledger" => &[
                "cash_date",
                "kbk",
                "gross_base_minor",
                "net_base_minor",
                "calculated_minor",
                "withheld_minor",
                "credit_minor",
                "ens_window",
                "notification_due",
                "payment_due",
            ][..],
            "pay_pit_deduction_ledger" => &["cash_date", "kbk", "entitlement_month", "base_group"],
            _ => &[
                "for_period_month",
                "bucket",
                "base_01_in_minor",
                "base_01_over_minor",
                "base_32_in_minor",
                "base_32_over_minor",
                "amount_01_in_minor",
                "amount_01_over_minor",
                "amount_32_in_minor",
                "amount_32_over_minor",
                "injury_base_minor",
                "injury_minor",
                "deficit_minor",
            ],
        };
        for required in [
            "org_id",
            "person_id",
            "direction_id",
            "source_id",
            "movement_kind",
            "delta_minor",
            "currency",
            "pack_sha256",
        ]
        .iter()
        .chain(fields)
        {
            assert!(
                t.columns.iter().any(|c| c.name == *required),
                "{name}.{required}"
            );
        }
        let p = DualDbDdlCompiler::compile_pg19(&t)?;
        let s = DualDbDdlCompiler::compile_sqlite_strict(&t)?;
        assert!(pg.contains(p.trim()) && sqlite.contains(s.trim()));
        assert!(s.contains(") STRICT;") && s.contains("ERR_WORM_IMMUTABLE"));
        assert!(p.contains(&format!("install_paired_force_rls('public', '{name}', 'org_id', 'direction_id', 'is_sensitive', true,")));
        for ddl in [s, p] {
            assert!(ddl.contains("CREATE UNIQUE INDEX"));
            assert!(ddl.contains(&format!(
                "{name} (org_id, source_id, movement_kind, {suffix})"
            )));
            assert!(
                ddl.contains("FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id)")
            );
            assert!(ddl.contains(
                "FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id)"
            ));
            if name != NAMES[2] {
                assert!(ddl.contains(
                    "FOREIGN KEY (org_id, source_id) REFERENCES hr_pay_period_tranche (org_id, id)"
                ));
            }
        }
    }
    Ok(())
}
