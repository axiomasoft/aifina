use super::traceability::{BATCH, CONTAINER, ENTRY, UNIT};
use crate::{
    DualDbDdlCompiler, SchemaGenError, baseline_table_specs, compile_all_pg19_migration,
    compile_all_sqlite_migration,
};

#[test]
fn register_parity() -> Result<(), SchemaGenError> {
    let specs = baseline_table_specs();
    let pg = compile_all_pg19_migration(&specs)?;
    let sqlite = compile_all_sqlite_migration(&specs)?;
    let installer = include_str!(
        "../../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
    );
    for clause in [
        "FORCE ROW LEVEL SECURITY",
        "AS RESTRICTIVE FOR ALL TO axioma_app",
        "AS PERMISSIVE FOR SELECT TO axioma_app",
    ] {
        assert!(installer.contains(clause), "{clause}");
    }
    let checks: &[(&str, &[&str])] = &[
        (CONTAINER, &["UNIQUE (org_id,sscc)"]),
        (
            UNIT,
            &[
                "UNIQUE (org_id,kiz_sgtin)",
                "FOREIGN KEY (org_id,cost_lot_id) REFERENCES inv_cost_lot_state(org_id,id)",
                "FOREIGN KEY (org_id,container_id) REFERENCES inv_sscc_container(org_id,id)",
                "FOREIGN KEY (org_id,warehouse_id) REFERENCES cst_record(org_id,id)",
                "FOREIGN KEY (org_id,item_variant_id) REFERENCES cst_record(org_id,id)",
                "CHECK (kiz_state <> 'FBS_WITHDRAWAL_PENDING' OR withdrawal_sla_date IS NOT NULL)",
            ],
        ),
        (
            BATCH,
            &["FOREIGN KEY (org_id,root_lot_id) REFERENCES inv_cost_lot_state(org_id,id)"],
        ),
        (
            ENTRY,
            &[
                "UNIQUE (org_id,basis_operation_id,line_id,batch_id)",
                "FOREIGN KEY (org_id,batch_id) REFERENCES inv_customs_batch(org_id,id)",
                "FOREIGN KEY (org_id,document_id) REFERENCES doc_header(org_id,id)",
                "FOREIGN KEY (org_id,document_id,line_id) REFERENCES doc_line(org_id,document_id,id)",
            ],
        ),
    ];
    for &(name, clauses) in checks {
        let table = specs
            .iter()
            .find(|t| t.name == name)
            .expect("registered table");
        let p = DualDbDdlCompiler::compile_pg19(table)?;
        let s = DualDbDdlCompiler::compile_sqlite_strict(table)?;
        assert!(
            pg.contains(&p) && sqlite.contains(&s),
            "{name} missing from production baseline"
        );
        assert!(s.contains(") STRICT;"));
        assert!(p.contains(&format!(
            "install_paired_force_rls('public', '{name}', 'org_id'"
        )));
        for ddl in [&p, &s] {
            assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization(id)"));
            if name == ENTRY {
                let destination = ddl
                    .lines()
                    .find(|line| line.trim_start().starts_with("destination "))
                    .expect("destination column");
                assert!(destination.contains("NOT NULL") && destination.contains("CHECK"));
            }
            for clause in clauses {
                assert!(ddl.contains(clause), "{name}: {clause}");
            }
        }
    }
    Ok(())
}
