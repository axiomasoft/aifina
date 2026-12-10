//! Migration runs, donor-scoped evidence and parallel-run posting lineage.
use crate::{
    ColumnSpec, IndexSpec,
    LogicalType::{
        BoolFlag, BusinessDate, CanonicalText as Text, DigestBlob, MoneyMinorI64,
        PrefixedUlid as Id,
    },
    MutabilityPolicy::{self, AppendOnlyWorm, MutableTenant},
    TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq, uqw},
};

const RUN: &str = "imp_migration_run";
const RUN_KEY: &[&str] = &["tenant_id", "org_id", "donor_id", "id"];
const MUTABLE: MutabilityPolicy = MutableTenant {
    allow_delete: false,
};

fn child(
    name: &'static str,
    mut fields: Vec<ColumnSpec>,
    policy: MutabilityPolicy,
    indexes: Vec<IndexSpec>,
) -> TableSpec {
    let mut cols = vec![req("tenant_id", Id), req("donor_id", Id), req("run_id", Id)];
    cols.append(&mut fields);
    tbl(name, cols, policy, indexes)
}

/// Dependency-ordered baseline additions shared by both stores.
pub fn tables() -> Vec<TableSpec> {
    vec![
        tbl(
            RUN,
            vec![
                req("tenant_id", Id),
                req("donor_id", Id),
                req("batch_id", Id),
                req("cutoff_date", BusinessDate),
                req("base_currency", Text).with_check("length(base_currency) = 3"),
                opt("confirmation_digest", Text),
                opt("reviewer_id", Id),
                opt("report_jcs", crate::LogicalType::SignedJcsText),
                req("status", Text).with_check(
                    "status IN ('STAGED','MAPPED','OPENED','RECONCILED','BLOCKED','PARALLEL_RUN')",
                ),
            ],
            MUTABLE,
            vec![
                uq("imp_run_scope_uq", RUN_KEY.to_vec()),
                uq(
                    "imp_batch_opening_uq",
                    vec!["tenant_id", "org_id", "batch_id"],
                ),
            ],
        ),
        child(
            "imp_identity_map",
            vec![
                req("source_kind", Text),
                req("source_id", Text),
                req("target_id", Id),
            ],
            MUTABLE,
            vec![uq(
                "imp_identity_source_uq",
                vec![
                    "tenant_id",
                    "org_id",
                    "donor_id",
                    "source_kind",
                    "source_id",
                ],
            )],
        ),
        child(
            "imp_account_map",
            vec![
                req("source_code", Text),
                req("target_code", Text),
                req("status", Text)
                    .with_check("status IN ('DETERMINISTIC','PROPOSED_DRAFT','CONFIRMED')"),
                opt("confirmation_id", Id)
                    .with_check("status <> 'CONFIRMED' OR confirmation_id IS NOT NULL"),
            ],
            MUTABLE,
            vec![uq(
                "imp_account_source_uq",
                vec!["tenant_id", "org_id", "run_id", "source_code"],
            )],
        ),
        child(
            "imp_onec_osv_staging",
            vec![
                req("account_code", Text),
                opt("subconto_id", Id),
                req("opening_debit_minor", MoneyMinorI64),
                req("opening_credit_minor", MoneyMinorI64),
                req("turnover_debit_minor", MoneyMinorI64),
                req("turnover_credit_minor", MoneyMinorI64),
                req("closing_debit_minor", MoneyMinorI64),
                req("closing_credit_minor", MoneyMinorI64),
            ],
            AppendOnlyWorm,
            vec![],
        ),
        child(
            "imp_anomaly",
            vec![req("rule_code", Text), req("source_row_id", Id)],
            AppendOnlyWorm,
            vec![],
        ),
        child(
            "imp_subledger_opening",
            vec![
                req("role", Text),
                req("seeds_jcs", crate::LogicalType::SignedJcsText),
            ],
            AppendOnlyWorm,
            vec![uq("imp_seed_role_uq", vec!["org_id", "run_id", "role"])],
        ),
        child(
            "inv_cost_lot",
            vec![
                req("warehouse_id", Id),
                req("item_id", Id),
                req("qty_micro", crate::LogicalType::QtyMicroI64),
                req("cost_minor", MoneyMinorI64),
                req("currency", Text),
                req("received_on", BusinessDate),
            ],
            MUTABLE,
            vec![],
        ),
        child(
            "hr_avg_earnings_12m",
            vec![
                req("employment_id", Id),
                req("month_start", BusinessDate),
                req("base_minor", MoneyMinorI64),
                req("currency", Text),
            ],
            AppendOnlyWorm,
            vec![],
        ),
        child(
            "imp_doc_sync_state",
            vec![
                req("source_doc_id", Text),
                req("version_hash_sha256", DigestBlob)
                    .with_check("length(version_hash_sha256) = 32"),
                req("posted_entry_id", Id),
                req("is_active", BoolFlag),
            ],
            MUTABLE,
            vec![
                uqw(
                    "imp_doc_current_uq",
                    vec!["tenant_id", "org_id", "donor_id", "source_doc_id"],
                    "is_active",
                ),
                uq(
                    "imp_doc_donor_version_uq",
                    vec![
                        "tenant_id",
                        "org_id",
                        "donor_id",
                        "source_doc_id",
                        "version_hash_sha256",
                    ],
                ),
            ],
        ),
    ]
}

const RUN_FK: &str = ",\n    FOREIGN KEY (tenant_id,org_id,donor_id,run_id) REFERENCES imp_migration_run(tenant_id,org_id,donor_id,id)";

fn foreign_keys(name: &str) -> &'static str {
    match name {
        RUN => {
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization(id),\n    FOREIGN KEY (org_id,batch_id) REFERENCES imp_batch(org_id,id)"
        }
        "imp_identity_map"
        | "imp_account_map"
        | "imp_onec_osv_staging"
        | "imp_anomaly"
        | "imp_subledger_opening"
        | "inv_cost_lot"
        | "hr_avg_earnings_12m"
        | "imp_doc_sync_state" => RUN_FK,
        _ => "",
    }
}

pub(crate) fn append_foreign_keys(name: &str, out: &mut String) {
    out.push_str(foreign_keys(name));
    match name {
        "inv_cost_lot"=>out.push_str(",\n    FOREIGN KEY (org_id,warehouse_id) REFERENCES cst_record(org_id,id),\n    FOREIGN KEY (org_id,item_id) REFERENCES cst_record(org_id,id)"),
        "hr_avg_earnings_12m"=>out.push_str(",\n    FOREIGN KEY (org_id,employment_id) REFERENCES hr_employment(org_id,id)"),
        "imp_doc_sync_state" => out.push_str(
            ",\n    FOREIGN KEY (org_id,posted_entry_id) REFERENCES fin_journal_entry(org_id,id)",
        ),
        "imp_anomaly" => {
            out.push_str(",\n    FOREIGN KEY (org_id,source_row_id) REFERENCES imp_row(org_id,id)")
        }
        _ => {}
    }
}

pub(crate) fn append_tenant_policy(t: &TableSpec, out: &mut String) {
    if !foreign_keys(t.name).is_empty()
        || t.name.starts_with("finbridge_")
        || t.name.starts_with("resto_")
    {
        let n = t.name;
        let tenant = "tenant_id = (SELECT current_setting('axioma.tenant_id', true))";
        out.push_str(&format!("DROP POLICY IF EXISTS imp_tenant_scope ON public.{n};\nCREATE POLICY imp_tenant_scope ON public.{n} AS RESTRICTIVE FOR ALL TO axioma_app USING ({tenant}) WITH CHECK ({tenant});\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn migration_core_smoke_dual_db_ddl() -> Result<(), SchemaGenError> {
        let installer = include_str!(
            "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        assert!(installer.contains("ALTER TABLE %s FORCE ROW LEVEL SECURITY"));
        assert!(installer.contains("AS RESTRICTIVE FOR ALL TO axioma_app"));
        let baseline = baseline_table_specs();
        for spec in tables() {
            assert_eq!(baseline.iter().filter(|s| **s == spec).count(), 1);
            let pg = DualDbDdlCompiler::compile_pg19(&spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
            assert!(sqlite.contains("STRICT"));
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
                spec.name
            )));
            assert!(pg.contains("AS RESTRICTIVE FOR ALL TO axioma_app"));
            for ddl in [pg, sqlite] {
                assert!(ddl.contains("tenant_id TEXT") && ddl.contains("org_id TEXT"));
                let parent = if spec.name == RUN {
                    "REFERENCES imp_batch(org_id,id)"
                } else {
                    "REFERENCES imp_migration_run(tenant_id,org_id,donor_id,id)"
                };
                assert!(ddl.contains(parent));
                if spec.name == "imp_doc_sync_state" {
                    assert!(
                        ddl.contains("CREATE UNIQUE INDEX IF NOT EXISTS imp_doc_donor_version_uq")
                    );
                    assert!(ddl.contains(
                        "(tenant_id, org_id, donor_id, source_doc_id, version_hash_sha256)"
                    ));
                }
            }
        }
        Ok(())
    }
}
