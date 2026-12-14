use crate::{
    DualDbDdlCompiler, SchemaGenError, baseline_table_specs, compile_all_pg19_migration,
    compile_all_sqlite_migration,
};

#[test]
fn reconciliation_schema_parity() -> Result<(), SchemaGenError> {
    let specs = baseline_table_specs();
    let pg = compile_all_pg19_migration(&specs)?;
    let sqlite = compile_all_sqlite_migration(&specs)?;
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (path, expected) in [
        (
            "migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql",
            &pg,
        ),
        (
            "infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql",
            &pg,
        ),
        (
            "migrations/sqlite/0003_sdk_baseline_tables_strict.sql",
            &sqlite,
        ),
    ] {
        assert!(
            crate::release_parity::baseline(
                std::fs::read_to_string(base.join(path)).expect("baseline"),
                !path.starts_with("migrations/sqlite/")
            )? == *expected,
            "{path}"
        );
    }
    let installer = std::fs::read_to_string(
        base.join("infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"),
    )
    .expect("paired installer");
    for clause in [
        "FORCE ROW LEVEL SECURITY",
        "AS RESTRICTIVE FOR ALL TO axioma_app",
        "AS PERMISSIVE FOR SELECT TO axioma_app",
    ] {
        assert!(installer.contains(clause), "{clause}");
    }
    let names = [
        "inv_short_position",
        "inv_short_position_cover",
        "inv_unbilled_receipt_link",
        "inv_cost_adjustment_allocation",
        "inv_movement_sequence",
        "inv_stocktake",
        "inv_stocktake_line",
    ];
    for name in names {
        let table = specs
            .iter()
            .find(|t| t.name == name)
            .expect("registered table");
        let p = DualDbDdlCompiler::compile_pg19(table)?;
        let s = DualDbDdlCompiler::compile_sqlite_strict(table)?;
        assert!(p.contains(&format!(
            "install_paired_force_rls('public', '{name}', 'org_id'"
        )));
        assert!(s.contains(") STRICT;"));
        for ddl in [&p, &s] {
            assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization(id)"));
            if name == "inv_short_position" {
                assert!(ddl.contains(
                    "status = 'COVERED' AND open_qty_micro = 0 AND open_provisional_minor = 0"
                ));
                assert!(ddl.contains(
                    "status = 'OPEN' AND open_qty_micro > 0 AND open_provisional_minor >= 0"
                ));
            }
            if name == "inv_unbilled_receipt_link" {
                assert!(ddl.contains("UNIQUE (org_id,invoice_line_id)"));
                assert!(ddl.contains("CHECK ((invoice_id IS NULL) = (invoice_line_id IS NULL))"));
                assert!(ddl.contains("OLD.invoice_id IS NOT NULL"));
            }
            if name == "inv_short_position_cover" {
                for check in [
                    "UNIQUE (org_id,short_position_id,cost_lot_id)",
                    "delta_minor = actual_minor - released_minor",
                    "delta_minor = 0 OR posting_entry_id IS NOT NULL",
                    "REFERENCES inv_cost_lot_state",
                    "REFERENCES inv_short_position",
                ] {
                    assert!(ddl.contains(check), "{check}");
                }
            }
            if name == "inv_movement_sequence" {
                assert!(ddl.contains("UNIQUE (org_id,movement_id)"));
                assert!(ddl.contains("UNIQUE (org_id,seq)"));
            }
        }
        if matches!(
            name,
            "inv_short_position_cover" | "inv_cost_adjustment_allocation" | "inv_movement_sequence"
        ) {
            assert!(p.contains(&format!("BEFORE UPDATE OR DELETE ON public.{name}")));
            for op in ["UPDATE", "DELETE"] {
                assert!(s.contains(&format!("BEFORE {op} ON {name} ")));
            }
        }
    }
    for (name, check, columns) in [
        ("inv_stock_movement", "qty_micro <> 0", 8),
        ("inv_cost_adjustment", "kind = 'AVCO_POOL_REBALANCE'", 6),
        ("inv_cost_lot", "REFERENCES imp_migration_run", 11),
    ] {
        let table = specs
            .iter()
            .find(|t| t.name == name)
            .expect("existing stock table");
        assert_eq!(table.columns.len(), columns);
        assert!(DualDbDdlCompiler::compile_pg19(table)?.contains(check));
        assert!(DualDbDdlCompiler::compile_sqlite_strict(table)?.contains(check));
    }
    Ok(())
}
