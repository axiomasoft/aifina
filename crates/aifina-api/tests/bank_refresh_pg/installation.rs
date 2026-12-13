use super::*;
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, adapters::tax,
};

async fn catalog_keys(pool: &PgPool, c: &TenantCtx) -> Check {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    for table in catalog::TABLES {
        let policies: Vec<String> = sqlx::query_scalar("SELECT polname||'/'||polcmd::text||'/'||polpermissive::text
          FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1)
          AND c.relrowsecurity AND c.relforcerowsecurity AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY 1")
          .bind(table).fetch_all(tx.conn()).await?;
        assert_eq!(
            policies,
            [
                "axg_scope_delete/d/true",
                "axg_scope_insert/a/true",
                "axg_scope_select/r/true",
                "axg_scope_update/w/true",
                "axg_tenant/*/false"
            ],
            "{table}"
        );
        let unique: Vec<String> = sqlx::query_scalar("SELECT string_agg(a.attname,',' ORDER BY k.n)
            FROM pg_index i CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY k(col,n)
            JOIN pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=k.col
            WHERE i.indrelid=to_regclass($1) AND i.indisunique AND i.indisvalid GROUP BY i.indexrelid ORDER BY 1")
            .bind(table).fetch_all(tx.conn()).await?;
        assert_eq!(unique, catalog::unique(table), "{table}");
        let foreign: Vec<String> = sqlx::query_scalar("SELECT c.confrelid::regclass::text||':'||string_agg(a.attname||'='||b.attname,',' ORDER BY k.n)
            FROM pg_constraint c CROSS JOIN LATERAL unnest(c.conkey,c.confkey) WITH ORDINALITY k(src,dst,n)
            JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=k.src
            JOIN pg_attribute b ON b.attrelid=c.confrelid AND b.attnum=k.dst
            WHERE c.conrelid=to_regclass($1) AND c.contype='f' AND c.convalidated GROUP BY c.oid,c.confrelid ORDER BY 1")
            .bind(table).fetch_all(tx.conn()).await?;
        assert_eq!(foreign, catalog::foreign(table), "{table}");
    }
    tx.commit().await?;
    Ok(())
}

async fn rejected(
    pool: &PgPool,
    c: &TenantCtx,
    sql: &'static str,
    org: Option<&str>,
    code: &str,
) -> Check {
    let mut tx = role_tx(pool, c, "axioma_app", true).await?;
    let mut q = sqlx::query(sql);
    if let Some(id) = org {
        q = q.bind(id);
    }
    let e = q.execute(tx.conn()).await.expect_err("rejected DML");
    assert_eq!(
        e.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(code),
        "{sql} {e}"
    );
    tx.rollback().await?;
    Ok(())
}

pub(super) async fn scope(pool: &PgPool, c: &TenantCtx, peers: [&TenantCtx; 2]) -> Check {
    catalog_keys(pool, c).await?;
    for (table, check) in catalog::TABLES.into_iter().zip(catalog::CHECKS) {
        for (actor, n) in [(c, 1_i64), (peers[0], 0), (peers[1], 0)] {
            let mut tx = role_tx(pool, actor, "axioma_app", true).await?;
            let rows: i64 =
                sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                    .fetch_one(tx.conn())
                    .await?;
            assert_eq!(rows, n, "{table}");
            if n == 0 {
                let updated = sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET id=id")))
                    .execute(tx.conn())
                    .await?;
                assert_eq!(updated.rows_affected(), 0, "{table}");
            }
            tx.commit().await?;
        }
        rejected(pool, c, check, None, "23514").await?;
    }
    for sql in [
        "UPDATE bnk_sync_job SET dispatch_fence=-1",
        "UPDATE bnk_sync_job SET dispatch_until_ms=-1",
    ] {
        rejected(pool, c, sql, None, "23514").await?;
    }
    for peer in peers {
        for sql in catalog::INSERTS {
            rejected(pool, peer, sql, Some(c.org_id.as_str()), "42501").await?;
        }
        for sql in &catalog::INSERTS[1..4] {
            rejected(pool, peer, sql, Some(peer.org_id.as_str()), "23503").await?;
        }
    }
    Ok(())
}

pub(super) async fn history(pg: &TestPg19, admin: &PgPool, c: &TenantCtx) -> Check {
    for (name, pending) in [("refresh_parent", false), ("refresh_legacy", true)] {
        sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(admin)
            .await?;
        let dsn = pg.dsn(name, "postgres", "metadata_admin");
        let db = PgPool::connect(&dsn).await?;
        for ddl in [
            include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
            PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        ] {
            sqlx::raw_sql(ddl).execute(&db).await?;
        }
        let (base, _) = PG19_SDK_BASELINE_TABLES_RLS_SQL
            .split_once("-- Table: public.bnk_connection")
            .ok_or("bank")?;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "{base}{} COMMIT;",
            catalog::legacy(true, pending)
        )))
        .execute(&db)
        .await?;
        let mut tx = role_tx(&db, c, "postgres", true).await?;
        let shape: (bool, bool) = sqlx::query_as("SELECT to_regclass('bnk_sync_job') IS NOT NULL,
           EXISTS(SELECT 1 FROM pg_attribute WHERE attrelid='bnk_connection'::regclass AND attname='refresh_job_id')")
           .fetch_one(tx.conn()).await?;
        assert_eq!(shape, (pending, false));
        sqlx::query(catalog::USD).execute(tx.conn()).await?;
        sqlx::query(catalog::ORGANIZATION)
            .bind(c.org_id.as_str())
            .bind(c.tenant_id.as_str())
            .execute(tx.conn())
            .await?;
        sqlx::raw_sql(AssertSqlSafe(catalog::rows(c.org_id.as_str(), pending)))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
        database::apply_dp_ddl(&db).await?;
        epoch(&db, c, 1, false).await?;
        db.close().await;
        for pass in 0..2 {
            if pass == 1 {
                let db = PgPool::connect(&dsn).await?;
                tax::migrate(&db).await?;
                db.close().await;
            }
            let (pool, _, _) = open_in(pg, &[c], name).await?;
            catalog_keys(&pool, c).await?;
            let mut tx = role_tx(&pool, c, "axioma_app", false).await?;
            let row: (i64, i64, i64, i64) = sqlx::query_as(bank_lease::HISTORY)
                .bind(c.org_id.as_str())
                .fetch_one(tx.conn())
                .await?;
            assert_eq!(
                row,
                if pending {
                    (7, 9, 1, 700)
                } else {
                    (7, 9, 0, 0)
                }
            );
            let prior: i64 = sqlx::query_scalar(catalog::PRIOR)
                .bind(c.org_id.as_str())
                .fetch_one(tx.conn())
                .await?;
            assert_eq!(prior, i64::from(pending));
            tx.commit().await?;
            for sql in bank_lease::BAD_STATE {
                rejected(&pool, c, sql, None, "23514").await?;
            }
            pool.close().await;
        }
    }
    Ok(())
}
