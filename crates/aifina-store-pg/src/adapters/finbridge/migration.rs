use crate::PgStoreError;
use aifina_schema_gen::{DualDbDdlCompiler, SchemaGenError, finbridge_tables};
use sqlx::{AssertSqlSafe, PgPool};

fn forward_sql() -> Result<String, SchemaGenError> {
    let mut sql =
        String::from("SELECT pg_advisory_xact_lock(hashtext('finbridge_storage_install'));\n");
    for spec in finbridge_tables::tables() {
        if spec.name == "finbridge_quarantine" {
            sql.push_str(&format!(
                include_str!("../../../sql/finbridge/recover_openings.sql"),
                economic_fk = finbridge_tables::ECONOMIC_FK
            ));
        }
        sql.push_str(&DualDbDdlCompiler::compile_pg19(&spec)?);
    }
    for column in finbridge_tables::RECON_BALANCE_COLUMNS {
        sql.push_str(&super::super::schema_upgrade::rename_prefixed_column(
            "public.finbridge_acc62_recon",
            column,
        ));
    }
    sql.push_str(&format!(
        include_str!("../../../sql/finbridge/recover_posting_groups.sql"),
        missing = include_str!(
            "../../../../aifina-store-sqlite/sql/finbridge/missing_primary_groups.sql"
        ),
    ));
    sql.push_str(crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL);
    Ok(sql)
}
/// Install or upgrade FinBridge storage using a direct administrative pool.
pub async fn install(pool: &PgPool) -> Result<(), PgStoreError> {
    let sql = forward_sql().map_err(|e| PgStoreError::Backend(e.to_string()))?;
    let backend = |e: sqlx::Error| PgStoreError::Backend(e.to_string());
    let mut tx = pool.begin().await.map_err(backend)?;
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    tx.commit().await.map_err(backend)
}

#[cfg(test)]
#[path = "../../../tests/support/finbridge_baseline.rs"]
mod finbridge_baseline;

#[cfg(test)]
mod tests {
    use super::*;
    use finbridge_baseline::Installed;

    #[test]
    fn deployed_receipt_groups_are_recovered_before_cdc_is_installed()
    -> Result<(), Box<dyn std::error::Error>> {
        // Both deployed PG 0003 paths at 9eff921 have blob 4041924c.
        let deployed = Installed::Receipts.baseline()?;
        assert!(deployed.contains(finbridge_tables::ECONOMIC_FK));
        assert!(!deployed.contains("finbridge_fact_posting_group"));
        let forward = forward_sql()?;
        let mut remaining = forward.as_str();
        for marker in [
            "pg_advisory_xact_lock",
            "CREATE TABLE IF NOT EXISTS public.finbridge_fact_posting_group",
            "FOREIGN KEY (tenant_id,org_id,source_fact_ref) REFERENCES finbridge_inbox_fact",
            "FOREIGN KEY (org_id,posting_group_id) REFERENCES fin_posting_group",
            "uq_finbridge_group_owner ON public.finbridge_fact_posting_group (org_id, posting_group_id)",
            "install_paired_force_rls('public', 'finbridge_fact_posting_group', 'org_id', NULL, NULL, true, false, false)",
            "ON public.finbridge_fact_posting_group AS RESTRICTIVE FOR ALL TO axioma_app",
            "LOCK TABLE public.finbridge_inbox_fact, public.finbridge_fact_posting_group IN ACCESS EXCLUSIVE MODE",
            "ALTER TABLE public.finbridge_inbox_fact NO FORCE ROW LEVEL SECURITY",
            "ALTER TABLE public.finbridge_fact_posting_group NO FORCE ROW LEVEL SECURITY",
            "IF EXISTS (SELECT f.id",
            "INSERT INTO public.finbridge_fact_posting_group",
            "FROM finbridge_inbox_fact f",
            "m.org_id=f.org_id AND m.posting_group_id=f.posting_group_id",
            "m.tenant_id=f.tenant_id AND m.source_fact_ref=f.source_fact_ref",
            "RAISE EXCEPTION 'incomplete FinBridge primary group backfill'",
            "ALTER TABLE public.finbridge_fact_posting_group FORCE ROW LEVEL SECURITY",
            "ALTER TABLE public.finbridge_inbox_fact FORCE ROW LEVEL SECURITY",
            crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
        ] {
            remaining = remaining.split_once(marker).expect(marker).1;
        }
        Ok(())
    }

    #[test]
    fn deployed_index_is_recovered_before_active_uniqueness_and_fencing()
    -> Result<(), Box<dyn std::error::Error>> {
        let deployed = Installed::Quarantine.baseline()?;
        assert!(deployed.contains("uq_finbridge_quarantine_economic ON public.finbridge_quarantine (org_id, source_fact_ref, economic_content_sha256) WHERE (economic_content_sha256 IS NOT NULL)"));
        assert!(!deployed.contains("finbridge_economic_identity"));
        let forward = forward_sql()?;
        let mut remaining = forward.as_str();
        for marker in [
            "pg_advisory_xact_lock",
            "CREATE TABLE IF NOT EXISTS public.finbridge_economic_identity",
            "IF to_regclass('public.uq_finbridge_quarantine_economic') IS NOT NULL",
            "IN ACCESS EXCLUSIVE MODE",
            "INSERT INTO public.finbridge_economic_identity",
            "IF copied <> expected",
            finbridge_tables::ECONOMIC_FK,
            "DROP INDEX public.uq_finbridge_quarantine_economic",
            "ALTER TABLE public.finbridge_economic_identity FORCE ROW LEVEL SECURITY",
            "END IF;",
            "CREATE UNIQUE INDEX IF NOT EXISTS uq_finbridge_quarantine_active",
            crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
        ] {
            remaining = remaining.split_once(marker).expect(marker).1;
        }
        for spec in finbridge_tables::tables() {
            let sql = DualDbDdlCompiler::compile_pg19(&spec)?;
            assert!(
                forward.contains(&sql) && crate::PG19_SDK_BASELINE_TABLES_RLS_SQL.contains(&sql)
            );
            assert!(
                sql.contains("install_paired_force_rls")
                    && sql.contains("AS RESTRICTIVE FOR ALL TO axioma_app")
            );
            assert!(sql.contains("FOREIGN KEY") && sql.contains("axioma.tenant_id"));
        }
        assert!(forward.contains("install_paired_force_rls('public', 'finbridge_economic_identity', 'org_id', NULL, NULL, true, false, false)"));
        let installer = include_str!(
            "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        for grant in [
            "GRANT SELECT, INSERT ON TABLE %s TO axioma_app",
            "ALTER TABLE %s FORCE ROW LEVEL SECURITY",
            "AS PERMISSIVE FOR SELECT TO axioma_app",
        ] {
            assert!(installer.contains(grant));
        }
        Ok(())
    }
}
