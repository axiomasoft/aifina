//! Exercise the populated predecessor without the current baseline or omnibus migrations.
use super::{TestRes, ctx, database, role_tx};
use aifina_core::{OrgId, TaxId, TenantCtx, TenantId};
use aifina_store_pg::{
    self as pg, PgPool, PgStoreError, TenantPrologueCtx,
    adapters::{ru_vat, tax},
};
use aifina_testkit::{
    TestPg19,
    regcloud::*,
    vat_scenario::fixtures::{self, P41_ORG_ID as ORG},
};
use sqlx::AssertSqlSafe;

const APP: &str = "axioma_app";
const GUARD: &str = "axioma_ledger_guard";

async fn evidence(pool: &PgPool, c: &TenantCtx) -> TestRes {
    let mut tx = role_tx(pool, c, APP, false).await?;
    for (sql, expected) in historical_rows(true) {
        assert_eq!(
            sqlx::query_scalar::<_, String>(sql)
                .fetch_all(tx.conn())
                .await?,
            expected
        );
    }
    tx.rollback().await?;
    Ok(())
}

pub(super) async fn upgrade(server: &TestPg19, admin: &PgPool) -> TestRes {
    sqlx::query("CREATE DATABASE watch_history")
        .execute(admin)
        .await?;
    let dsn = server.dsn("watch_history", "postgres", "metadata_admin");
    let pool = PgPool::connect(&dsn).await?;
    for sql in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        &fixtures::predecessor_p41_schema(true)?.0,
        pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&pool).await?;
    }
    let mut owner = ctx();
    owner.tenant_id = TenantId::parse(TENANT)?;
    owner.org_id = OrgId::parse(ORG)?;
    let mut sibling = ctx();
    sibling.tenant_id = TenantId::parse(TENANT)?;
    sibling.org_id = OrgId::parse(SIBLING)?;
    let foreign = ctx();
    for c in [&owner, &sibling, &foreign] {
        database::seed_pg_org_and_accounts(
            &pool,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let mut seed = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role=replica")
        .execute(&mut *seed)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(history(true)))
        .execute(&mut *seed)
        .await?;
    seed.commit().await?;
    ru_vat::migrate(&pool).await?;
    sqlx::raw_sql(AssertSqlSafe(predecessor(true)?))
        .execute(&pool)
        .await?;
    let tables = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_tables WHERE schemaname='public' AND tablename LIKE 'regcloud\\_%'",
        )
    };
    assert_eq!(tables().fetch_one(&pool).await?, 0);
    evidence(&pool, &owner).await?;
    for _ in 0..2 {
        tax::migrate(&pool).await?;
        assert_eq!(tables().fetch_one(&pool).await?, 7);
        evidence(&pool, &owner).await?;
    }
    pool.close().await;
    let pool = PgPool::connect(&dsn).await?;
    evidence(&pool, &owner).await?;
    catalog(&pool).await?;
    // Let the non-bypass owner reach the WORM guards past the admission trigger.
    // This disposable DB grant does not change either runtime role.
    sqlx::query("GRANT EXECUTE ON FUNCTION axioma.assert_write_admission(TEXT) TO aifina_owner")
        .execute(&pool)
        .await?;
    matrix(&pool, &owner, &sibling, &foreign).await?;
    pool.close().await;
    Ok(())
}

pub(super) async fn catalog(pool: &PgPool) -> TestRes {
    for (i, column, parent, deferred) in EDGES {
        let edges=sqlx::query_as::<_,(String,String,bool,bool)>(
            "SELECT a.attname::text,b.attname::text,c.condeferrable,c.condeferred FROM pg_constraint c
             CROSS JOIN LATERAL unnest(c.conkey,c.confkey) WITH ORDINALITY AS k(src,dst,seq)
             JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=k.src
             JOIN pg_attribute b ON b.attrelid=c.confrelid AND b.attnum=k.dst
             WHERE c.contype='f' AND c.convalidated AND c.conrelid=to_regclass($1)
             AND c.confrelid=to_regclass($2) ORDER BY c.oid,k.seq")
             .bind(TABLES[i]).bind(parent).fetch_all(pool).await?;
        assert_eq!(
            edges,
            [
                ("org_id".into(), "org_id".into(), deferred, deferred),
                (column.into(), "id".into(), deferred, deferred)
            ]
        );
    }
    for table in TABLES {
        let flags: (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity,relforcerowsecurity FROM pg_class WHERE oid=to_regclass($1)",
        )
        .bind(table)
        .fetch_one(pool)
        .await?;
        assert_eq!(flags, (true, true));
        let policies:Vec<String>=sqlx::query_scalar("SELECT policyname::text FROM pg_policies WHERE schemaname='public' AND tablename=$1 AND (
          (permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%org_id = %axioma.current_org_id()%' AND with_check=qual
           AND ((roles=ARRAY['axioma_app']::name[] AND policyname='axg_tenant') OR (roles=ARRAY['axioma_ledger_guard']::name[] AND policyname='axg_guard_tenant')))
          OR (permissive='PERMISSIVE' AND roles=ARRAY['axioma_app']::name[] AND
           ((cmd='SELECT' AND qual LIKE '%axioma.current_actor_id()%IS NOT NULL%') OR (cmd='INSERT' AND with_check LIKE '%axioma.current_actor_id()%IS NOT NULL%')))
          OR (permissive='PERMISSIVE' AND roles=ARRAY['axioma_ledger_guard']::name[] AND cmd='ALL' AND qual LIKE '%axioma.current_org_id()%IS NOT NULL%' AND with_check LIKE '%org_id = %axioma.current_org_id()%'))
          ORDER BY policyname").bind(table).fetch_all(pool).await?;
        assert_eq!(
            policies,
            [
                "axg_guard_scope",
                "axg_guard_tenant",
                "axg_scope_insert",
                "axg_scope_select",
                "axg_tenant"
            ],
            "{table}"
        );
    }
    Ok(())
}

pub(super) async fn deny(
    pool: &PgPool,
    c: &TenantCtx,
    role: &str,
    sql: String,
    state: &str,
    reason: &str,
) -> TestRes {
    let mut tx = role_tx(pool, c, role, true).await?;
    let err = sqlx::query(AssertSqlSafe(sql))
        .execute(tx.conn())
        .await
        .err()
        .ok_or("forbidden write")?;
    let db = err.as_database_error().ok_or("driver failure")?;
    assert_eq!(db.code().as_deref(), Some(state), "{err}");
    assert!(db.message().contains(reason), "{err}");
    tx.rollback().await?;
    Ok(())
}

async fn matrix(
    pool: &PgPool,
    owner: &TenantCtx,
    sibling: &TenantCtx,
    foreign: &TenantCtx,
) -> TestRes {
    assert!(matches!(
        TenantPrologueCtx::from_verified_tenant_ctx(owner, 0, false),
        Err(PgStoreError::InvalidPrologue(_))
    ));
    let ids = TABLES.map(|_| TaxId::generate());
    let other = TABLES.map(|_| TaxId::generate());
    for (c, keys) in [(owner, &ids), (sibling, &other)] {
        let mut tx = role_tx(pool, c, APP, true).await?;
        for (i, id) in keys.iter().enumerate() {
            let sql = insert(true, i, c.org_id.as_str(), id, &keys[i.saturating_sub(1)]);
            assert_eq!(
                sqlx::query(AssertSqlSafe(sql))
                    .execute(tx.conn())
                    .await?
                    .rows_affected(),
                1
            );
        }
        tx.commit().await?;
    }
    for (i, table) in TABLES.into_iter().enumerate() {
        let parent = &ids[i.saturating_sub(1)];
        for role in [APP, GUARD] {
            for c in [owner, sibling, foreign] {
                let mut tx = role_tx(pool, c, role, true).await?;
                let user: String = sqlx::query_scalar("SELECT current_user::text")
                    .fetch_one(tx.conn())
                    .await?;
                assert_eq!(user, role);
                let n: i64 = sqlx::query_scalar(AssertSqlSafe(selection(table, ORG, &ids[i])))
                    .fetch_one(tx.conn())
                    .await?;
                assert_eq!(n, i64::from(c.org_id == owner.org_id), "{table} {role}");
                if i == 0 {
                    let updated = sqlx::query(AssertSqlSafe(advance(ORG)))
                        .execute(tx.conn())
                        .await?;
                    assert_eq!(updated.rows_affected(), u64::from(c.org_id == owner.org_id));
                }
                tx.rollback().await?;
                if c.org_id != owner.org_id {
                    let why = if role == GUARD && i > 0 {
                        "permission denied"
                    } else {
                        "row-level security"
                    };
                    deny(
                        pool,
                        c,
                        role,
                        insert(true, i, ORG, &TaxId::generate(), parent),
                        "42501",
                        why,
                    )
                    .await?;
                }
            }
            if i > 0 {
                for sql in changes(table, ORG) {
                    deny(pool, owner, role, sql, "42501", "permission denied").await?;
                }
            }
        }
        if i > 0 {
            // Owner is subject to FORCE RLS and has DML privileges, so even zero rows hit the statement guard.
            for sql in changes(table, ORG) {
                deny(
                    pool,
                    owner,
                    "aifina_owner",
                    sql,
                    "55000",
                    "ERR_WORM_IMMUTABLE",
                )
                .await?;
            }
        }
        if (1..=6).contains(&i) {
            deny(
                pool,
                owner,
                APP,
                insert(true, i, ORG, &TaxId::generate(), &other[i - 1]),
                "23503",
                "foreign key",
            )
            .await?;
        }
    }
    let mut tx = role_tx(pool, owner, APP, true).await?;
    sqlx::query(AssertSqlSafe(advance(ORG)))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let mut tx = role_tx(pool, owner, APP, false).await?;
    let token: String = sqlx::query_scalar(
        "SELECT cursor_token FROM regcloud_source_cursor WHERE source_code='feed'",
    )
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(token, "advanced");
    tx.rollback().await?;
    deny(
        pool,
        owner,
        APP,
        insert(true, 0, ORG, &TaxId::generate(), &ids[0]),
        "23505",
        "regcloud_source_cursor_org_source_uq",
    )
    .await?;
    for (event, lock) in BAD_PROPOSALS {
        let mut tx = role_tx(pool, owner, APP, true).await?;
        let sql = proposal(ORG, &TaxId::generate(), event, lock);
        assert_eq!(
            sqlx::query(AssertSqlSafe(sql))
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        let err = tx.commit().await.err().ok_or("deferred parent accepted")?;
        assert!(
            matches!(&err,PgStoreError::Backend(s) if s.starts_with("database error (sqlstate=Some(\"23503\"),")),
            "{err}"
        );
    }
    Ok(())
}
