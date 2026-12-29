//! Product-specific embedding DDL layered over [`erp_sdk_schema_gen::schemas::core::scenario_tables`].

pub use erp_sdk_schema_gen::schemas::core::scenario_tables::{foreign_keys, tables};

use crate::{
    LogicalType::{CanonicalText as Text, DigestBlob},
    MutabilityPolicy::MutableTenant,
    dual_db_ddl_generator::req,
    dual_db_ddl_generator::tbl,
};

/// Optional, model-specific derived data. Install separately from the portable
/// baseline so a cluster without pgvector can still serve lexical history.
pub fn embedding_ddl(pg: bool) -> Result<String, crate::SchemaGenError> {
    use crate::{DualDbDdlCompiler, dual_db_ddl_generator::NamedConstraint};
    let spec = tbl(
        "org_categorization_embedding",
        vec![
            req("model_revision", Text).with_check(
                "model_revision = 'Qwen3-Embedding-0.6B@97b0c614be4d77ee51c0cef4e5f07c00f9eb65b3'",
            ),
            req("embedding", DigestBlob),
        ],
        MutableTenant {
            allow_delete: false,
        },
        vec![],
    )
    .with_constraint(NamedConstraint::dual(
        "org_embedding_memory_fk",
        "FOREIGN KEY (org_id, id) REFERENCES org_categorization_memory (org_id, id)",
    ))
    .with_constraint(NamedConstraint {
        name: "org_embedding_shape",
        clause_pg: "CHECK (l2_norm(embedding) BETWEEN 1012 AND 1036)",
        clause_sqlite: Some("CHECK (length(embedding) = 1024 AND embedding <> zeroblob(1024))"),
    });
    if !pg {
        return DualDbDdlCompiler::compile_sqlite_strict(&spec);
    }
    let mut ddl = DualDbDdlCompiler::compile_pg19(&spec)?.replacen(
        "embedding BYTEA",
        "embedding halfvec(512)",
        1,
    );
    ddl.push_str(
        "REVOKE DELETE ON public.org_categorization_embedding FROM axioma_app;
         REVOKE ALL ON public.org_categorization_embedding FROM axioma_ledger_guard;
         CREATE OR REPLACE TRIGGER trg_org_categorization_embedding_write_admission
             BEFORE INSERT OR UPDATE OR DELETE ON public.org_categorization_embedding
             FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_write_admission_stmt_guard();
         CREATE OR REPLACE TRIGGER trg_org_categorization_embedding_cdc_capture
             AFTER INSERT OR UPDATE OR DELETE ON public.org_categorization_embedding
             FOR EACH ROW EXECUTE FUNCTION axioma.fn_capture_migration_cdc();\n",
    );
    Ok(ddl)
}

#[test]
fn scenario_runner_ddl_compilation_and_rls_policies() -> Result<(), crate::SchemaGenError> {
    use crate::{DualDbDdlCompiler, baseline_table_specs};
    let catalog = baseline_table_specs();
    for spec in tables() {
        assert!(catalog.contains(&spec));
        let pg = DualDbDdlCompiler::compile_pg19(&spec)?;
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
        assert!(sqlite.contains(") STRICT;"));
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
            spec.name
        )));
    }
    let installer = include_str!(
        "../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
    );
    for clause in [
        "ENABLE ROW LEVEL SECURITY",
        "FORCE ROW LEVEL SECURITY",
        "AS RESTRICTIVE FOR ALL TO axioma_app",
        "AS PERMISSIVE FOR SELECT TO axioma_app",
    ] {
        assert!(installer.contains(clause));
    }
    Ok(())
}
