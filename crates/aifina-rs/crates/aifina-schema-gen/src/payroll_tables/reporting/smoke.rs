use super::*;
use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

#[test]
fn eio_mrot_schema_parity() -> Result<(), SchemaGenError> {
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
    for base in [
        "hr_person",
        "hr_employment",
        "hr_pii_vault",
        "pay_calc_register",
        "pay_ndfl_ledger",
    ] {
        let forbidden = format!("ALTER TABLE {base}");
        assert!(
            !pg.contains(&forbidden) && !sqlite.contains(&forbidden),
            "{forbidden}"
        );
    }

    let name = NAMES[0];
    let specs = baseline_table_specs();
    let table = new_tables()
        .into_iter()
        .find(|t| t.name == name)
        .ok_or_else(|| SchemaGenError::InvalidTableSpec {
            table: name.into(),
            detail: "missing table spec".into(),
        })?;
    assert!(is_payroll_table(name) && specs.contains(&table));
    assert!(table.columns.iter().all(|c| !c.nullable));
    for required in [
        "org_id",
        "id",
        "person_id",
        "direction_id",
        "is_sensitive",
        "for_period_month",
        "currency",
        "active_days",
        "month_days",
        "imputed_base_minor",
        "contrib_minor",
        "pack_sha256",
    ] {
        assert!(
            table.columns.iter().any(|c| c.name == required),
            "{name}.{required}"
        );
    }

    let pg_ddl = DualDbDdlCompiler::compile_pg19(&table)?;
    let sqlite_ddl = DualDbDdlCompiler::compile_sqlite_strict(&table)?;
    assert!(pg.contains(pg_ddl.trim()) && sqlite.contains(sqlite_ddl.trim()));
    assert!(sqlite_ddl.contains(") STRICT;") && sqlite_ddl.contains("ERR_WORM_IMMUTABLE"));
    assert!(pg_ddl.contains(
        "install_paired_force_rls('public', 'pay_eio_imputed_mrot_ledger', 'org_id', 'direction_id', 'is_sensitive', true,"
    ));
    for ddl in [&sqlite_ddl, &pg_ddl] {
        for expected in [
            "CREATE UNIQUE INDEX",
            "pay_eio_imputed_mrot_ledger (org_id, person_id, for_period_month)",
            "CHECK (active_days <= month_days)",
            "FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id) ON DELETE RESTRICT",
            "FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT",
        ] {
            assert!(ddl.contains(expected), "missing `{expected}`");
        }
    }
    Ok(())
}
