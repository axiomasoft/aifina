//! Catalog, ownership, M08 and upgrade probes with the application's actual privileges.
use super::*;
use catalog::*;

fn sqlstate(e: sqlx::Error, state: &str) {
    assert_eq!(
        e.as_database_error().and_then(|d| d.code()).as_deref(),
        Some(state),
        "{e}"
    );
}
pub(super) async fn installed(pool: &PgPool, c: &TenantCtx) -> Check {
    let mut tx = role_tx(pool, c, ROLE, true).await?;
    for (name, _) in TABLES {
        let roles: Vec<String> = sqlx::query_scalar(
            "SELECT polname||'/'||polcmd::text||'/'||polpermissive::text
            FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1)
            AND c.relrowsecurity AND c.relforcerowsecurity AND row_security_active(c.oid)
            AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY 1",
        )
        .bind(name)
        .fetch_all(tx.conn())
        .await?;
        let mut expected = vec![
            "axg_scope_delete/d/true",
            "axg_scope_insert/a/true",
            "axg_scope_select/r/true",
            "axg_scope_update/w/true",
            "axg_tenant/*/false",
        ];
        match name {
            "trs_bdds_limit" => {
                expected.extend(["treasury_read/r/false", "treasury_write/w/false"])
            }
            "trs_budget_scope" => expected.push("treasury_article/*/false"),
            "trs_payment_request" => expected.push("treasury_scope/*/false"),
            "trs_payment_instruction" => expected.push("treasury_request/*/false"),
            _ => (),
        }
        assert_eq!(roles, expected, "{name}");
        let (fk, unique) = keys(name);
        let references:Vec<String>=sqlx::query_scalar(
            "SELECT t.relname||':'||string_agg(a.attname||'='||b.attname,',' ORDER BY k.seq)
             FROM pg_constraint c CROSS JOIN LATERAL unnest(c.conkey,c.confkey) WITH ORDINALITY AS k(src,dst,seq)
             JOIN pg_class t ON t.oid=c.confrelid
             JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=k.src
             JOIN pg_attribute b ON b.attrelid=c.confrelid AND b.attnum=k.dst
             WHERE c.conrelid=to_regclass($1) AND c.contype='f' AND c.convalidated
             GROUP BY c.oid,t.relname ORDER BY 1").bind(name).fetch_all(tx.conn()).await?;
        assert_eq!(references, fk, "{name}");
        let indices: Vec<String> = sqlx::query_scalar(
            "SELECT string_agg(a.attname,',' ORDER BY k.seq)
             FROM pg_index i CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(num,seq)
             JOIN pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=k.num
             WHERE i.indrelid=to_regclass($1) AND i.indisunique AND i.indisvalid
             GROUP BY i.indexrelid ORDER BY 1",
        )
        .bind(name)
        .fetch_all(tx.conn())
        .await?;
        assert_eq!(indices, unique, "{name}");
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(LINK)
            .fetch_one(tx.conn())
            .await?,
        1
    );
    // The limit must be insertable but unreadable until its immutable scope exists.
    assert_eq!(
        sqlx::query(ORPHAN)
            .execute(tx.conn())
            .await?
            .rows_affected(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM trs_bdds_limit WHERE limit_minor=1")
            .fetch_one(tx.conn())
            .await?,
        0
    );
    for (sql, state) in checks(true) {
        sqlx::query("SAVEPOINT probe").execute(tx.conn()).await?;
        sqlstate(
            sqlx::query(AssertSqlSafe(sql))
                .execute(tx.conn())
                .await
                .err()
                .ok_or(sql)?,
            state,
        );
        sqlx::query("ROLLBACK TO probe").execute(tx.conn()).await?;
    }
    tx.rollback().await?;
    Ok(())
}

pub(super) async fn isolation(pool: &PgPool, c: &TenantCtx, peers: &[&TenantCtx]) -> Check {
    for (table, n) in TABLES {
        let mut own = role_tx(pool, c, ROLE, false).await?;
        let rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT to_jsonb(t)::text FROM {table} t"
        )))
        .fetch_all(own.conn())
        .await?;
        assert_eq!(i64::try_from(rows.len())?, n);
        own.commit().await?;
        for peer in peers {
            let mut tx = role_tx(pool, peer, ROLE, true).await?;
            assert_eq!(
                sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                    "SELECT count(*) FROM {table}"
                )))
                .fetch_one(tx.conn())
                .await?,
                0
            );
            let result = sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET id=id")))
                .execute(tx.conn())
                .await;
            if matches!(table, "trs_budget_scope" | "trs_payment_instruction") {
                sqlstate(result.err().ok_or("mutable instruction or scope")?, "42501");
                tx.rollback().await?;
                tx = role_tx(pool, peer, ROLE, true).await?;
            } else {
                assert_eq!(result?.rows_affected(), 0);
            }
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
pub(super) async fn visible(pool: &PgPool, c: &TenantCtx, total: i64) -> Check {
    let mut tx = role_tx(pool, c, ROLE, true).await?;
    let (lines, requests, amount, consumed): (i64, i64, i64, i64) = match total {
        3000 => (3, 42, 4200, 100),
        1000 => (2, 22, 2200, 100),
        900 => (1, 20, 2000, 100),
        2900 => (2, 40, 4000, 100),
        100 => (1, 2, 200, 0),
        _ => return Err("unexpected total".into()),
    };
    let got:(i64,i64,i64,i64,i64,i64,i64)=sqlx::query_as("SELECT count(*),sum(reserved_minor)::bigint,sum(consumed_minor)::bigint,
        (SELECT count(*) FROM trs_budget_scope),(SELECT count(*) FROM trs_payment_request),
        (SELECT sum(amount_minor)::bigint FROM trs_payment_request),(SELECT count(*) FROM trs_payment_instruction) FROM trs_bdds_limit").fetch_one(tx.conn()).await?;
    assert_eq!(
        got,
        (lines, total, consumed, lines, requests, amount, requests)
    );
    for (table, n) in [("trs_bdds_limit", lines), ("trs_payment_request", requests)] {
        let result = sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET id=id")))
            .execute(tx.conn())
            .await?;
        assert_eq!(i64::try_from(result.rows_affected())?, n);
    }
    tx.rollback().await?;
    Ok(())
}

pub(super) async fn histories(pg: &TestPg19, admin: &PgPool, c: &TenantCtx) -> Check {
    use aifina_store_pg::{
        DATA_PLANE_IDEMPOTENCY_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        PG19_SDK_BASELINE_TABLES_RLS_SQL, apply_data_plane_p23_migrations,
    };
    for (name, populated) in [("parents", false), ("deployed", true)] {
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(admin)
            .await?;
        let dsn = pg.dsn(name, "postgres", "metadata_admin");
        let db = PgPool::connect(&dsn).await?;
        let setup = predecessor(
            PG19_SDK_BASELINE_TABLES_RLS_SQL,
            true,
            populated,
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
            let (pool, _, _) = open_in(pg, &[c], name).await?;
            if !populated && pass == 0 {
                let mut tx = role_tx(&pool, c, ROLE, true).await?;
                sqlx::raw_sql(AssertSqlSafe(legacy_rows(&c.org_id)))
                    .execute(tx.conn())
                    .await?;
                tx.commit().await?;
            }
            installed(&pool, c).await?;
            pool.close().await;
            if pass == 0 {
                let db = PgPool::connect(&dsn).await?;
                aifina_store_pg::adapters::tax::migrate(&db).await?;
                db.close().await;
            }
        }
    }
    Ok(())
}
