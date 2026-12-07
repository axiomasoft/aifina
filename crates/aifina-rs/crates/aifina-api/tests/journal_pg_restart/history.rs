//! Upgrade real predecessor tables in two isolated databases on the shared PG19 host.
use aifina_store_pg::{PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PgPool, apply_journal_migration};
use aifina_testkit::{
    TestPg19,
    journal_history::{GROUP, RECOVERED, history, predecessor_schema},
};
use sqlx::AssertSqlSafe;
const JOURNAL_CATALOG: &str = "
    WITH journal AS (SELECT oid,relname,relrowsecurity,relforcerowsecurity FROM pg_class
       WHERE relnamespace='public'::regnamespace AND relkind='r'
         AND (relname LIKE 'fin_journal_%' OR relname LIKE 'rpt_rollup_%' OR relname IN
          ('fin_group_anchor','fin_entry_seal','fin_period_lock','fin_tax_period_lock','fin_posting_group','fin_storno_ceiling','fin_soft_post_admission')))
    SELECT concat_ws('|',j.relname,'column',a.attname,format_type(a.atttypid,a.atttypmod),a.attnotnull)
       FROM journal j JOIN pg_attribute a ON a.attrelid=j.oid AND a.attnum>0 AND NOT a.attisdropped
    UNION ALL SELECT concat_ws('|',relname,'constraint',pg_get_constraintdef(c.oid)) FROM journal j
       JOIN pg_constraint c ON c.conrelid=j.oid
    UNION ALL SELECT concat_ws('|',relname,'index',pg_get_indexdef(i.indexrelid)) FROM journal j
       JOIN pg_index i ON i.indrelid=j.oid
    UNION ALL SELECT concat_ws('|',relname,'rls',relrowsecurity,relforcerowsecurity,p.polname,p.polpermissive)
       FROM journal j JOIN pg_policy p ON p.polrelid=j.oid
    ORDER BY 1";
pub(super) async fn exercise(
    pg: &TestPg19,
    admin: &PgPool,
) -> Result<(), Box<dyn std::error::Error>> {
    for (db, ambiguous) in [("journal_history", false), ("journal_ambiguous", true)] {
        sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {db}")))
            .execute(admin)
            .await?;
        let pool = PgPool::connect(&pg.dsn(db, "postgres", "metadata_admin")).await?;
        sqlx::raw_sql(include_str!(
            "../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
            .execute(&pool)
            .await?;
        sqlx::raw_sql(AssertSqlSafe(predecessor_schema(true)?))
            .execute(&pool)
            .await?;
        for ddl in [
            aifina_store_pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL,
            aifina_store_pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
            aifina_store_pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
            aifina_store_pg::DATA_PLANE_P27_PARTNER_TX2_DDL_SQL,
        ] {
            sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
                .execute(&pool)
                .await?;
        }
        aifina_store_pg::adapters::coa::apply_coa_dimensions_migration(&pool).await?;
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role=replica")
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(AssertSqlSafe(history(ambiguous)))
            .execute(&mut *tx)
            .await?;
        sqlx::query("GRANT SELECT ON tax_period_lock TO aifina_migrator")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        sqlx::query("ALTER ROLE aifina_migrator PASSWORD 'history_migrator'")
            .execute(&pool)
            .await?;
        let migrator = PgPool::connect(&pg.dsn(db, "aifina_migrator", "history_migrator")).await?;
        let result = apply_journal_migration(&migrator).await;
        if ambiguous {
            assert!(result.err().is_some_and(|e| e.to_string().contains(GROUP)));
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM information_schema.columns WHERE table_name='fin_journal_entry' AND column_name='posting_group_id'").fetch_one(&pool).await?;
            assert_eq!(count, 0);
        } else {
            result?;
            aifina_store_pg::apply_settlement_migration(&migrator).await?;
            let catalog = sqlx::query_scalar::<_, String>(JOURNAL_CATALOG);
            assert_eq!(
                catalog.fetch_all(&pool).await?,
                sqlx::query_scalar::<_, String>(JOURNAL_CATALOG)
                    .fetch_all(admin)
                    .await?
            );
            assert_eq!(
                sqlx::query_scalar::<_, i64>(RECOVERED)
                    .fetch_one(&pool)
                    .await?,
                1
            );
        }
        migrator.close().await;
        pool.close().await;
    }
    Ok(())
}
