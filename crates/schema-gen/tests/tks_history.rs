//! Literal contracts for each released tenant table, independent of generator metadata.
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, ru_tks_tables};

#[path = "support/tks_release.rs"]
mod tks_release;

#[test]
fn tks_history_ordered_keys_and_guards() -> Result<(), Box<dyn std::error::Error>> {
    let expected = [
        (
            "ru_tax_submission_outbox",
            "fns_authority_code, artifact_sha256",
            true,
            &["snapshot_id) REFERENCES tax_return_snapshot"][..],
        ),
        (
            "ru_tks_docflow",
            "operator_name, operator_docflow_id",
            false,
            &["submission_id) REFERENCES ru_tax_submission_outbox"],
        ),
        (
            "ru_tks_demand",
            "docflow_id, demand_number",
            false,
            &["docflow_id) REFERENCES ru_tks_docflow"],
        ),
        (
            "ru_tks_demand_item_submission",
            "demand_id, item_code, submission_id",
            true,
            &[
                "demand_id) REFERENCES ru_tks_demand",
                "submission_id) REFERENCES ru_tax_submission_outbox",
            ],
        ),
    ];
    let baseline = baseline_table_specs();
    for pg in [true, false] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../migrations")
            .join(if pg { "pg" } else { "sqlite" })
            .join(ru_tks_tables::MIGRATION);
        let release = tks_release::current(pg, &std::fs::read_to_string(path)?);
        assert_eq!(ru_tks_tables::upgrade_sql(pg)?, release);
        let mut rest = release.as_str();
        for (table, key, worm, edges) in expected {
            let spec = baseline
                .iter()
                .find(|t| t.name == table)
                .ok_or("missing baseline")?;
            assert!(spec.rls.tenant_scoped);
            let ddl = if pg {
                DualDbDdlCompiler::compile_pg19(spec)?
            } else {
                DualDbDdlCompiler::compile_sqlite_strict(spec)?
            };
            rest = rest.strip_prefix(&ddl).ok_or(table)?;
            let name = if pg {
                format!("public.{table}")
            } else {
                table.to_owned()
            };
            assert!(ddl.starts_with(&format!("CREATE TABLE IF NOT EXISTS {name} (")));
            assert!(ddl.contains("PRIMARY KEY (org_id, id)"));
            assert_eq!(ddl.matches("CREATE UNIQUE INDEX").count(), 1);
            assert!(ddl.contains(&format!(" ON {name} (org_id, {key});")));
            assert_eq!(ddl.matches("FOREIGN KEY").count(), edges.len() + 1);
            assert!(ddl.contains(
                "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT"
            ));
            for edge in edges {
                assert!(ddl.contains(&format!(
                    "FOREIGN KEY (org_id, {edge} (org_id, id) ON DELETE RESTRICT"
                )));
            }
            if pg {
                assert!(ddl.contains(&format!("CALL axioma.install_paired_force_rls('public', '{table}', 'org_id', NULL, NULL, {worm}, false, false);")));
                assert_eq!(
                    ddl.matches("BEFORE UPDATE OR DELETE").count(),
                    if worm { 2 } else { 0 }
                );
            } else {
                assert!(ddl.contains(") STRICT;"));
                for action in ["UPDATE", "DELETE"] {
                    assert_eq!(ddl.contains(&format!("BEFORE {action} ON {table} BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE')")),worm);
                }
            }
        }
        assert!(rest.is_empty());
    }
    Ok(())
}
