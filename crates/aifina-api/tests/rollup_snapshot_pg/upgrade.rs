//! Preserve the original materialized rows, not just the delta backfill.
use super::*;
use aifina_store_pg as pg;

async fn catalog(pool: &PgPool) -> Check<Vec<String>> {
    let keys=sqlx::query_scalar::<_,String>("WITH t AS (SELECT oid,relname FROM pg_class
        WHERE relnamespace='public'::regnamespace AND relkind='r' AND
        (relname LIKE 'rpt_rollup_%' OR relname IN ('rpt_bucket_delta','rpt_turnover_bucket','fin_journal_corr_pair')))
        SELECT t.relname||':'||pg_get_constraintdef(c.oid) FROM t JOIN pg_constraint c ON c.conrelid=t.oid
        UNION ALL SELECT concat_ws(':',t.relname,a.attnum,a.attname,format_type(a.atttypid,a.atttypmod),a.attnotnull,pg_get_expr(d.adbin,d.adrelid))
          FROM t JOIN pg_attribute a ON a.attrelid=t.oid AND a.attnum>0 AND NOT a.attisdropped
          LEFT JOIN pg_attrdef d ON d.adrelid=t.oid AND d.adnum=a.attnum
        UNION ALL SELECT pg_get_indexdef(i.indexrelid) FROM t JOIN pg_index i ON i.indrelid=t.oid
        UNION ALL SELECT concat_ws(':',t.relname,p.polname,p.polpermissive,p.polcmd,p.polroles,pg_get_expr(p.polqual,p.polrelid))
          FROM t JOIN pg_policy p ON p.polrelid=t.oid ORDER BY 1").fetch_all(pool).await?;
    for side in ["debit", "credit"] {
        assert!(keys.contains(&format!("fin_journal_corr_pair:FOREIGN KEY (org_id, entry_id, {side}_line_no) REFERENCES fin_journal_line(org_id, entry_id, line_no)")));
    }
    Ok(keys)
}

async fn witness(pool: &PgPool, c: &TenantCtx, upgraded: bool) -> Check<Vec<snapshot::Legacy>> {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let mut all = vec![];
    for &(table, _) in &snapshot::TABLES[..3] {
        let rows = sqlx::query_as(AssertSqlSafe(snapshot::history_sql(table, upgraded)))
            .bind(OWNER)
            .fetch_all(tx.conn())
            .await?;
        snapshot::history(table, &rows)?;
        all.extend(rows);
    }
    tx.commit().await?;
    Ok(all)
}

pub(super) async fn exercise(pg: &TestPg19, clean: &PgPool, c: &TenantCtx) -> Check {
    const OLD: &str = "rollup_history";
    sqlx::raw_sql("CREATE DATABASE rollup_history")
        .execute(clean)
        .await?;
    let admin = PgPool::connect(&pg.dsn(OLD, "postgres", "metadata_admin")).await?;
    let ddl = snapshot::predecessor(true)?;
    for sql in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        &ddl,
        pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
        pg::DATA_PLANE_P27_PARTNER_TX2_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(&admin)
            .await?;
    }
    database::seed_pg_org_and_accounts(&admin, c.tenant_id.as_str(), OWNER, 1, "ACTIVE", false)
        .await?;
    let mut tx = begin_write_tx(&admin, &prologue(c)?).await?;
    sqlx::raw_sql(AssertSqlSafe(snapshot::seed(OWNER)?))
        .execute(tx.conn())
        .await?;
    let group: String =
        sqlx::query_scalar("SELECT posting_group_id FROM fin_journal_entry WHERE org_id=$1")
            .bind(OWNER)
            .fetch_one(tx.conn())
            .await?;
    for sql in [
        include_str!(
            "../../../aifina-store-pg/sql/universal_journal/queries/project_account_day.sql"
        ),
        include_str!(
            "../../../aifina-store-pg/sql/universal_journal/queries/project_analytic_month.sql"
        ),
        include_str!(
            "../../../aifina-store-pg/sql/universal_journal/queries/project_corr_month.sql"
        ),
    ] {
        sqlx::query(AssertSqlSafe(sql.to_owned()))
            .bind(OWNER)
            .bind(&group)
            .execute(tx.conn())
            .await?;
    }
    tx.commit().await?;
    let (pool, _, _) = open_in(pg, &[c], OLD).await?;
    let original = witness(&pool, c, false).await?;
    pool.close().await;
    // The full baseline assumes the projection's stripe index can already be built.
    pg::apply_journal_migration(&admin).await?;
    let expected = catalog(clean).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        assert_eq!(catalog(&admin).await?, expected);
        let (pool, _, q) = open_in(pg, &[c], OLD).await?;
        assert_eq!(witness(&pool, c, true).await?, original);
        let mut tx = begin_read_tx(&pool, &prologue(c)?).await?;
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM rpt_bucket_delta WHERE org_id=$1 AND stripe=1 AND committed_seq=1")
            .bind(OWNER).fetch_one(tx.conn()).await?,2);
        tx.commit().await?;
        current(&q, c, 1).await?;
        for (stripe, seq, valid) in snapshot::PROBES {
            let mut probe = begin_write_tx(&admin, &prologue(c)?).await?;
            let result = sqlx::query(snapshot::STRIPE_PROBE)
                .bind(OWNER)
                .bind(stripe)
                .bind(seq)
                .execute(probe.conn())
                .await;
            if valid {
                assert_eq!(result?.rows_affected(), 1);
            } else {
                let e = result.err().ok_or("accepted an invalid delta")?;
                assert_eq!(
                    e.as_database_error().and_then(|d| d.code()).as_deref(),
                    Some("23514"),
                    "{e}"
                );
            }
            probe.rollback().await?;
        }
        drop(q);
        pool.close().await;
    }
    admin.close().await;
    Ok(())
}
