//! Fresh and upgraded PostgreSQL catalogs must enforce identical constraints.
use super::*;
use catalog::*;

fn sqlstate(err: sqlx::Error, state: &str) {
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(state),
        "{err}"
    );
}

pub(super) async fn installed(db: &PgPool, c: &TenantCtx, history: Option<&str>) -> Test {
    for (name, _) in TABLES {
        let roles:Vec<String>=sqlx::query_scalar("SELECT polname||'/'||polcmd::text||'/'||polpermissive::text
            FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1)
            AND c.relrowsecurity AND c.relforcerowsecurity AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY 1")
            .bind(name).fetch_all(db).await?;
        assert_eq!(
            roles,
            [
                "axg_scope_delete/d/true",
                "axg_scope_insert/a/true",
                "axg_scope_select/r/true",
                "axg_scope_update/w/true",
                "axg_tenant/*/false"
            ],
            "{name}"
        );
        let (fk, unique) = keys(name);
        let mut references:Vec<String>=sqlx::query_scalar(
            "SELECT t.relname||':'||string_agg(a.attname||'='||b.attname,',' ORDER BY k.seq)
             FROM pg_constraint c CROSS JOIN LATERAL unnest(c.conkey,c.confkey) WITH ORDINALITY AS k(src,dst,seq)
             JOIN pg_class t ON t.oid=c.confrelid
             JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=k.src
             JOIN pg_attribute b ON b.attrelid=c.confrelid AND b.attnum=k.dst
             WHERE c.conrelid=to_regclass($1) AND c.contype='f' AND c.convalidated
             GROUP BY c.oid,t.relname").bind(name).fetch_all(db).await?;
        references.sort_unstable();
        assert_eq!(references, fk, "{name}");
        let mut indices: Vec<String> = sqlx::query_scalar(
            "SELECT string_agg(a.attname,',' ORDER BY k.seq)
             FROM pg_index i CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(num,seq)
             JOIN pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=k.num
             WHERE i.indrelid=to_regclass($1) AND i.indisunique AND i.indisvalid
             GROUP BY i.indexrelid",
        )
        .bind(name)
        .fetch_all(db)
        .await?;
        indices.sort_unstable();
        assert_eq!(indices, unique, "{name}");
    }
    if let Some(kind) = history {
        let mut tx = role_tx(db, c, "postgres", false).await?;
        for (sql, n) in preserved(kind, &c.org_id) {
            assert_eq!(
                sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql.as_str()))
                    .fetch_one(tx.conn())
                    .await?,
                n,
                "{sql}"
            );
        }
        tx.commit().await?;
        if kind != "parent_only" {
            let idx:String=sqlx::query_scalar("SELECT pg_get_indexdef(indexrelid) FROM pg_index WHERE indexrelid='legacy_slip_lookup'::regclass AND indisvalid").fetch_one(db).await?;
            assert!(idx.ends_with("(org_id, network_id)"), "{idx}");
            let mut tx = role_tx(db, c, "axioma_app", true).await?;
            sqlstate(
                sqlx::query(TRIGGER_PROBE)
                    .execute(tx.conn())
                    .await
                    .err()
                    .ok_or("missing legacy guard")?,
                "P0001",
            );
            tx.rollback().await?;
        }
    }
    let mut tx = role_tx(db, c, "axioma_app", true).await?;
    for (sql, state) in inserts(&c.org_id, history.is_some()) {
        sqlx::query("SAVEPOINT constraint_probe")
            .execute(tx.conn())
            .await?;
        let result = sqlx::query(AssertSqlSafe(sql)).execute(tx.conn()).await;
        if state == "ok" {
            assert_eq!(result?.rows_affected(), 1);
        } else {
            sqlstate(result.err().ok_or("invalid probe succeeded")?, state);
            sqlx::query("ROLLBACK TO constraint_probe")
                .execute(tx.conn())
                .await?;
        }
        sqlx::query("RELEASE constraint_probe")
            .execute(tx.conn())
            .await?;
    }
    tx.rollback().await?;
    Ok(())
}

pub(super) async fn histories(pg: &TestPg19, admin: &PgPool, c: &TenantCtx) -> Test {
    use aifina_store_pg::{
        DATA_PLANE_IDEMPOTENCY_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        PG19_SDK_BASELINE_TABLES_RLS_SQL, apply_data_plane_p23_migrations,
    };
    for kind in HISTORIES {
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {kind}")))
            .execute(admin)
            .await?;
        let dsn = pg.dsn(kind, "postgres", "metadata_admin");
        let db = PgPool::connect(&dsn).await?;
        let setup = predecessor(
            kind,
            true,
            PG19_SDK_BASELINE_TABLES_RLS_SQL,
            &c.org_id,
            &c.tenant_id,
        )?;
        for ddl in [
            include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
            PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
            &setup,
            DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        ] {
            sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&db).await?;
        }
        apply_data_plane_p23_migrations(&db).await?;
        // Bootstrap writer epoch and lineage before exercising the app role.
        database::seed_pg_org_and_accounts(
            &db,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
        db.close().await;
        for pass in 0..2 {
            let db = PgPool::connect(&dsn).await?;
            installed(&db, c, Some(kind)).await?;
            if pass == 0 {
                aifina_store_pg::adapters::tax::migrate(&db).await?;
            }
            db.close().await;
        }
    }
    Ok(())
}

pub(super) async fn isolation(pool: &PgPool, c: &TenantCtx, peers: &[&TenantCtx]) -> Test {
    for (table, n) in TABLES {
        let mut own = role_tx(pool, c, "axioma_app", false).await?;
        let rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT to_jsonb(t)::text FROM {table} t"
        )))
        .fetch_all(own.conn())
        .await?;
        assert_eq!(i64::try_from(rows.len())?, n);
        own.commit().await?;
        for peer in peers {
            let mut tx = role_tx(pool, peer, "axioma_app", true).await?;
            let visible: i64 =
                sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                    .fetch_one(tx.conn())
                    .await?;
            assert_eq!(visible, 0);
            assert_eq!(
                sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET id=id")))
                    .execute(tx.conn())
                    .await?
                    .rows_affected(),
                0
            );
            let insert = AssertSqlSafe(format!(
                "INSERT INTO {table} SELECT * FROM jsonb_populate_record(NULL::{table},$1::jsonb)"
            ));
            sqlstate(
                sqlx::query(insert)
                    .bind(&rows[0])
                    .execute(tx.conn())
                    .await
                    .err()
                    .ok_or("foreign insert")?,
                "42501",
            );
            tx.rollback().await?;
        }
    }
    Ok(())
}
