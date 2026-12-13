//! Runtime privileges, foreign scopes and installation over populated predecessor tables.
use super::*;
use aifina_store_pg::{PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, TenantPrologueCtx, begin_write_tx};
use sqlx::AssertSqlSafe;

const ACCESS: &str = "SELECT ARRAY[
    (SELECT count(*) FROM imp_batch WHERE org_id=$1),
    (SELECT count(*) FROM imp_row WHERE org_id=$1),
    (SELECT count(*) FROM custody_blob WHERE org_id=$1),
    (SELECT count(*) FROM pii_vault_subject WHERE org_id=$1),
    (SELECT count(*) FROM pii_vault_key WHERE org_id=$1),
    (SELECT count(*) FROM pii_vault_cipher WHERE org_id=$1),
    (SELECT count(*) FROM cmd_receipt WHERE org_id=$1 AND status='COMPLETED')]";

fn state(error: sqlx::Error, want: &str) -> Check {
    let code = error
        .as_database_error()
        .and_then(|e| e.code())
        .ok_or_else(|| error.to_string())?;
    assert_eq!(code, want, "{error}");
    Ok(())
}

pub(super) async fn isolation(pool: &PgPool, c: &TenantCtx, others: [&TenantCtx; 2]) -> Check {
    let org = c.org_id.as_str();
    let prologue = |ctx: &TenantCtx| TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false);
    let mut tx = begin_write_tx(pool, &prologue(c)?).await?;
    let role: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','USAGE')
        AND NOT (SELECT rolbypassrls OR rolsuper FROM pg_roles WHERE rolname=current_user)",
    )
    .fetch_one(tx.conn())
    .await?;
    assert!(role);
    let protected:i64=sqlx::query_scalar("SELECT count(*) FROM pg_class t
        WHERE relnamespace='public'::regnamespace AND relname IN ('imp_batch','imp_row','pii_vault_subject','pii_vault_key','pii_vault_cipher','custody_blob','cmd_receipt')
        AND relrowsecurity AND relforcerowsecurity AND has_table_privilege('axioma_app',t.oid,'SELECT')
        AND has_table_privilege('axioma_app',t.oid,'INSERT') AND has_table_privilege('axioma_app',t.oid,'UPDATE')
        AND EXISTS(SELECT FROM pg_policies WHERE schemaname='public' AND tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
          AND permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%org_id%current_org_id%' AND with_check LIKE '%org_id%current_org_id%')
        AND EXISTS(SELECT FROM pg_policies WHERE schemaname='public' AND tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
          AND permissive='PERMISSIVE' AND cmd='SELECT' AND qual LIKE '%current_actor_id%')").fetch_one(tx.conn()).await?;
    assert_eq!(protected, 7);
    let own: Vec<i64> = sqlx::query_scalar(ACCESS)
        .bind(org)
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(&own[..2], [11, 2006]);
    assert_eq!(own[2], 10);
    let owner_batch: String = sqlx::query_scalar(
        "SELECT id FROM imp_batch WHERE org_id=$1 AND source='afmig' ORDER BY id LIMIT 1",
    )
    .bind(org)
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(&own[3..], [1, 2, 2, 11]);
    tx.rollback().await?;
    let limited = TenantCtx {
        read_sensitive: false,
        ..c.clone()
    };
    let mut tx = begin_write_tx(pool, &prologue(&limited)?).await?;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM imp_row WHERE org_id=$1")
        .bind(org)
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(n, 2005);
    tx.rollback().await?;
    for ctx in others {
        let p = prologue(ctx)?;
        let mut tx = begin_write_tx(pool, &p).await?;
        let hidden: Vec<i64> = sqlx::query_scalar(ACCESS)
            .bind(org)
            .fetch_one(tx.conn())
            .await?;
        assert_eq!(hidden, [0; 7]);
        for sql in [
            "UPDATE imp_batch SET status=status WHERE org_id=$1",
            "UPDATE imp_row SET raw=raw WHERE org_id=$1",
            "UPDATE custody_blob SET content_type=content_type WHERE org_id=$1",
            "UPDATE pii_vault_subject SET vault_status=vault_status WHERE org_id=$1",
        ] {
            assert_eq!(
                sqlx::query(sql)
                    .bind(org)
                    .execute(tx.conn())
                    .await?
                    .rows_affected(),
                0
            );
        }
        tx.rollback().await?;
        for sql in [PRIOR_BATCH, PRIOR_ROW] {
            let mut tx = begin_write_tx(pool, &p).await?;
            state(
                sqlx::query(sql)
                    .bind(org)
                    .execute(tx.conn())
                    .await
                    .err()
                    .ok_or("forbidden insert succeeded")?,
                "42501",
            )?;
            tx.rollback().await?;
        }
        // Scope is valid but the composite FK must not resolve another organization's batch.
        let mut tx = begin_write_tx(pool, &p).await?;
        state(
            sqlx::query("INSERT INTO imp_migration_run(org_id,tenant_id,id,batch_id,donor_id,cutoff_date,base_currency,status)
                VALUES($1,$2,'run_01J00000000000000000000003',$3,'don_01J00000000000000000000004','2025-12-31','USD','STAGED')")
                .bind(ctx.org_id.as_str())
                .bind(ctx.tenant_id.as_str())
                .bind(&owner_batch)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("forbidden insert succeeded")?,
            "23503",
        )?;
        tx.rollback().await?;
    }
    Ok(())
}

async fn schema(db: &PgPool) -> Check<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT tablename||':'||privilege_type FROM
        (SELECT table_name AS tablename,privilege_type FROM information_schema.role_table_grants
        WHERE table_schema='public' AND grantee='axioma_app' AND table_name IN ('imp_batch','imp_row','imp_migration_run','imp_anomaly')) grants
        UNION ALL SELECT conrelid::regclass::text||':'||pg_get_constraintdef(oid) FROM pg_constraint
        WHERE contype='f' AND convalidated AND conrelid IN ('imp_migration_run'::regclass,'imp_anomaly'::regclass)
        UNION ALL SELECT indexdef FROM pg_indexes WHERE schemaname='public' AND indexname='imp_row_org_dedup_uq' ORDER BY 1").fetch_all(db).await?)
}

pub(super) async fn upgrade(pg: &TestPg19, fresh: &PgPool) -> Check {
    let reference = schema(fresh).await?;
    for target in [
        "REFERENCES imp_batch(org_id, id)",
        "REFERENCES imp_row(org_id, id)",
        "UNIQUE INDEX imp_row_org_dedup_uq",
        "imp_row:INSERT",
    ] {
        assert!(
            reference.iter().any(|r| r.contains(target)),
            "{reference:?}"
        );
    }
    sqlx::query("CREATE DATABASE migration_predecessor")
        .execute(fresh)
        .await?;
    let dsn = pg.dsn("migration_predecessor", "postgres", "metadata_admin");
    let db = PgPool::connect(&dsn).await?;
    for ddl in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    ] {
        sqlx::raw_sql(ddl).execute(&db).await?;
    }
    // Install only the historical dependency closure, before row uniqueness and anomalies.
    for name in ["imp_batch", "imp_row", "imp_migration_run"] {
        let mut table = aifina_schema_gen::baseline_table_specs()
            .into_iter()
            .find(|t| t.name == name)
            .ok_or("missing predecessor table")?;
        if name == "imp_row" {
            table.indexes.clear();
        }
        let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&table)?;
        sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&db).await?;
    }
    let ctx = journal_host::ctx();
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000001','USD','840',2,'HALF_UP','HALF_UP',1)")
        .execute(&db).await?;
    sqlx::query(COMPANY)
        .bind(org)
        .bind(tenant)
        .execute(&db)
        .await?;
    for sql in [PRIOR_BATCH, PRIOR_ROW] {
        sqlx::query(sql).bind(org).execute(&db).await?;
    }
    sqlx::query(PRIOR_RUN)
        .bind(org)
        .bind(tenant)
        .execute(&db)
        .await?;
    let check = async |pool: &PgPool| -> Check {
        let keys: Vec<String> = sqlx::query_scalar(PRIOR)
            .bind(org)
            .bind(tenant)
            .fetch_all(pool)
            .await?;
        assert_eq!(keys, [OLD]);
        Ok(())
    };
    check(&db).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&db).await?;
        check(&db).await?;
        assert_eq!(schema(&db).await?, reference);
    }
    db.close().await;
    let db = PgPool::connect(&dsn).await?;
    check(&db).await?;
    assert_eq!(schema(&db).await?, reference);
    db.close().await;
    Ok(())
}
