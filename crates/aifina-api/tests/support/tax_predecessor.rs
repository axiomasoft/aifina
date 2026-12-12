//! Frozen pre-RegCloud archive and checks common to tenant evidence migrations.
use super::{TestRes, ctx, database, role_tx};
use aifina_core::{OrgId, TenantCtx, TenantId};
use aifina_store_pg::{self as pg, PgPool, adapters::ru_vat};
use aifina_testkit::{
    regcloud::*,
    vat_scenario::fixtures::{self, P41_ORG_ID as ORG},
};
use sqlx::AssertSqlSafe;

pub(super) async fn seed(dsn: &str) -> TestRes<(PgPool, [TenantCtx; 3])> {
    let pool = PgPool::connect(dsn).await?;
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
    Ok((pool, [owner, sibling, foreign]))
}

pub(super) async fn catalog(
    pool: &PgPool,
    tables: &[&str],
    edges: &[(usize, &str, &str, bool)],
) -> TestRes {
    for (i, column, parent, deferred) in edges.iter().copied() {
        let edges=sqlx::query_as::<_,(String,String,bool,bool)>(
            "SELECT a.attname::text,b.attname::text,c.condeferrable,c.condeferred FROM pg_constraint c
             CROSS JOIN LATERAL unnest(c.conkey,c.confkey) WITH ORDINALITY AS k(src,dst,seq)
             JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=k.src
             JOIN pg_attribute b ON b.attrelid=c.confrelid AND b.attnum=k.dst
             WHERE c.contype='f' AND cardinality(c.conkey)=2 AND c.convalidated AND c.conrelid=to_regclass($1)
             AND c.confrelid=to_regclass($2) ORDER BY c.oid,k.seq")
             .bind(tables[i]).bind(parent).fetch_all(pool).await?;
        assert_eq!(
            edges,
            [
                ("org_id".into(), "org_id".into(), deferred, deferred),
                (column.into(), "id".into(), deferred, deferred)
            ]
        );
    }
    for &table in tables {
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
