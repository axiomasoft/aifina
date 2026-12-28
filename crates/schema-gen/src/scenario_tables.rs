//! Tenant-owned saga progress, immutable receipts and bank categorization evidence.
use crate::{
    LogicalType::{
        BoolFlag, CanonicalText as Text, MoneyMinorI64, PrefixedUlid as Id, SignedJcsText,
        UnixEpochMsI64,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

/// Install after the agent run, party, bank account and command receipt tables.
pub fn tables() -> Vec<TableSpec> {
    let mutable = MutableTenant {
        allow_delete: false,
    };
    vec![
        tbl(
            "agt_scenario_runs",
            vec![
                req("run_id", Id),
                req("scenario_code", Text),
                req("plan_jcs", SignedJcsText),
                req("total_steps", MoneyMinorI64).with_check("total_steps BETWEEN 1 AND 64"),
                req("completed_steps", MoneyMinorI64)
                    .with_check("completed_steps BETWEEN 0 AND total_steps"),
                req("status", Text).with_check(
                    "status IN ('running','compensating','compensated','retrying','completed')",
                ),
            ],
            mutable,
            vec![],
        ),
        tbl(
            "agt_idempotency_records",
            vec![
                req("scenario_run_id", Id),
                req("step_id", Text),
                req("direction", Text).with_check("direction IN ('execute','compensate')"),
                req("idempotency_key", Text).with_check("length(idempotency_key) = 64"),
                req("receipt_id", Id),
                req("lease_status", Text)
                    .with_check("lease_status IN ('executed','compensated_tombstone','reversed')"),
                opt("entry_id", Id),
            ],
            AppendOnlyWorm,
            vec![
                uq("agt_step_key_uq", vec!["org_id", "idempotency_key"]),
                uq("agt_step_receipt_uq", vec!["org_id", "receipt_id"]),
            ],
        ),
        tbl(
            "agt_bank_grant_terms",
            vec![
                req("account_id", Id),
                req("grantor_id", Id),
                req("authorization_jcs", SignedJcsText),
                req("expires_at_ms", UnixEpochMsI64),
                req("revoked", BoolFlag),
            ],
            mutable,
            vec![],
        ),
        tbl(
            "org_categorization_memory",
            vec![
                req("party_id", Id),
                req("account_id", Id),
                req("category", Text),
                req("purpose_key", Text),
                req("confirmed_count", MoneyMinorI64).with_check("confirmed_count >= 0"),
            ],
            mutable,
            vec![uq(
                "org_memory_pattern_uq",
                vec![
                    "org_id",
                    "account_id",
                    "party_id",
                    "purpose_key",
                    "category",
                ],
            )],
        ),
    ]
}

/// Optional, model-specific derived data. Install separately from the portable
/// baseline so a cluster without pgvector can still serve lexical history.
pub fn embedding_ddl(pg: bool) -> Result<String, crate::SchemaGenError> {
    use crate::{
        DualDbDdlCompiler, LogicalType::DigestBlob, dual_db_ddl_generator::NamedConstraint,
    };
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
    // The portable SDK has no extension types. Specialize only this binary
    // column, keeping the compiler's keys, policies and ownership intact.
    let mut ddl = DualDbDdlCompiler::compile_pg19(&spec)?.replacen(
        "embedding BYTEA",
        "embedding halfvec(512)",
        1,
    );
    // The global trigger pass runs before optional registers are created.
    // Install its guards on first use too, under the same trigger names.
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

pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "agt_scenario_runs" => {
            ",\n    FOREIGN KEY (org_id, run_id) REFERENCES agt_run (org_id, id)"
        }
        "agt_idempotency_records" => {
            ",\n    FOREIGN KEY (org_id, scenario_run_id) REFERENCES agt_scenario_runs (org_id, id),\n    FOREIGN KEY (org_id, receipt_id) REFERENCES cmd_receipt (org_id, id)"
        }
        "agt_bank_grant_terms" => {
            ",\n    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id)"
        }
        "org_categorization_memory" => {
            ",\n    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id),\n    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id)"
        }
        _ => "",
    }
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
        for ddl in [&pg, &sqlite] {
            assert!(ddl.contains("PRIMARY KEY (org_id, id)"));
            assert!(ddl.contains("FOREIGN KEY (org_id, "));
            match spec.name {
                "agt_scenario_runs" => assert!(ddl.contains("total_steps BETWEEN 1 AND 64")),
                "agt_idempotency_records" => {
                    assert!(ddl.contains("REFERENCES agt_scenario_runs (org_id, id)"));
                    assert!(ddl.contains("REFERENCES cmd_receipt (org_id, id)"));
                    for key in ["(org_id, receipt_id)", "(org_id, idempotency_key)"] {
                        assert!(
                            ddl.lines()
                                .any(|line| line.starts_with("CREATE UNIQUE INDEX")
                                    && line.contains(key))
                        );
                    }
                }
                "org_categorization_memory" => {
                    assert!(ddl.contains("REFERENCES party_party (org_id, id)"))
                }
                _ => assert!(ddl.contains("REFERENCES bnk_account (org_id, id)")),
            }
        }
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
