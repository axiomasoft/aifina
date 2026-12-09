//! Idempotent PostgreSQL 19 migration for the `ru_vat_*` operational tables and guards.

use aifina_schema_gen::ru_vat_tables::{UpgradeTarget, upgrade_sql};
use sqlx::{AssertSqlSafe, PgPool};

use crate::PgStoreError;

/// Applies the `ru_vat_*` tables, Paired FORCE RLS policies `TO axioma_app`, and guards idempotently.
pub async fn migrate(pool: &PgPool) -> Result<(), PgStoreError> {
    let backend = |e: sqlx::Error| PgStoreError::Backend(e.to_string());
    let mut tx = pool.begin().await.map_err(backend)?;
    sqlx::query("SELECT pg_advisory_xact_lock(7320040201)")
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    let ddl =
        upgrade_sql(UpgradeTarget::Postgres).map_err(|e| PgStoreError::Backend(e.to_string()))?;
    sqlx::raw_sql(AssertSqlSafe(ddl))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    sqlx::raw_sql(crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL)
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    tx.commit().await.map_err(backend)
}

#[cfg(test)]
mod tests {
    use super::*;
    mod installed {
        include!("../../../../aifina-testkit/fixtures/vat_advance/deployed.rs");
    }

    #[test]
    fn deployed_advance_catalog_changes_only_the_original_check()
    -> Result<(), Box<dyn std::error::Error>> {
        let old = installed::deployed("pg")?;
        let fresh = crate::PG19_SDK_BASELINE_TABLES_RLS_SQL;
        fn table<'a>(sql: &'a str, name: &str) -> &'a str {
            sql.split_once(&format!("-- Table: public.{name}\n"))
                .unwrap()
                .1
                .split("\n-- Table:")
                .next()
                .unwrap()
        }
        let ledger = "ru_vat_advance_ledger";
        let new_check = table(fresh, ledger)
            .lines()
            .find(|line| line.contains("CONSTRAINT ru_vat_advance_original_check"))
            .unwrap()
            .trim();
        let upgraded = table(&old, ledger)
            .replace(
                "orig_vat_minor BIGINT NOT NULL CHECK (orig_vat_minor > 0)",
                "orig_vat_minor BIGINT NOT NULL",
            )
            .replace(
                "CHECK (open_vat_minor <= orig_vat_minor)",
                &format!("CHECK (open_vat_minor <= orig_vat_minor),\n    {new_check}"),
            );
        assert_eq!(upgraded, table(fresh, ledger));
        assert_eq!(
            table(&old, "ru_vat_deduction_cap"),
            table(fresh, "ru_vat_deduction_cap")
        );
        let forward = upgrade_sql(UpgradeTarget::Postgres)?;
        assert!(forward.contains(&format!(
            "ALTER TABLE public.ru_vat_advance_ledger ADD {new_check} NOT VALID;"
        )));
        for clause in [
            "to_regclass('public.ru_vat_advance_ledger')",
            "c.conrelid=ledger AND c.contype='c' AND c.conkey=ARRAY[a.attnum]",
            "pg_get_expr(c.conbin,ledger,true)='orig_vat_minor > 0'",
            "VALIDATE CONSTRAINT ru_vat_advance_original_check",
            "install_paired_force_rls('public', 'ru_vat_advance_ledger', 'org_id'",
        ] {
            assert!(forward.contains(clause), "{clause}");
        }
        Ok(())
    }
}
