//! Populated upgrade and runtime row policies.
use super::*;
const FK:&str="SELECT t.relname||':'||pg_get_constraintdef(c.oid)||':'||c.convalidated||':'||has_table_privilege('axioma_app',t.oid,'INSERT')
    FROM pg_constraint c JOIN pg_class t ON t.oid=c.conrelid WHERE c.contype='f'
    AND (t.relname LIKE 'imp_%' OR t.relname IN ('inv_cost_lot','hr_avg_earnings_12m')) ORDER BY 1";

pub(super) async fn upgrade(
    pg: &TestPg19,
    c: &TenantCtx,
    others: [&TenantCtx; 2],
) -> Check<PgPool> {
    let fresh = journal_host::initialize(pg, &[]).await?;
    let reference: Vec<String> = sqlx::query_scalar(FK).fetch_all(&fresh).await?;
    assert!(
        reference
            .iter()
            .any(|k| k.contains("REFERENCES fin_journal_entry(org_id, id)"))
    );
    sqlx::query("CREATE DATABASE opening_history")
        .execute(&fresh)
        .await?;
    fresh.close().await;
    let dsn = pg.dsn("opening_history", "postgres", "metadata_admin");
    let admin = PgPool::connect(&dsn).await?;
    for ddl in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        aifina_store_pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    ] {
        sqlx::raw_sql(ddl).execute(&admin).await?;
    }
    for name in ["imp_batch", "imp_row", "imp_migration_run"] {
        let table = aifina_schema_gen::baseline_table_specs()
            .into_iter()
            .find(|t| t.name == name)
            .ok_or("missing predecessor")?;
        sqlx::raw_sql(AssertSqlSafe(
            aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&table)?,
        ))
        .execute(&admin)
        .await?;
    }
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000001','USD','840',2,'HALF_UP','HALF_UP',1),
              ('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1)").execute(&admin).await?;
    let (org, tenant) = (c.org_id.as_str(), c.tenant_id.as_str());
    sqlx::query(projection::COMPANY)
        .bind(org)
        .bind(tenant)
        .execute(&admin)
        .await?;
    for sql in [PRIOR_BATCH, PRIOR_ROW] {
        sqlx::query(sql).bind(org).execute(&admin).await?;
    }
    sqlx::query(PRIOR_RUN)
        .bind(org)
        .bind(tenant)
        .execute(&admin)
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
    check(&admin).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        check(&admin).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>(FK)
                .fetch_all(&admin)
                .await?,
            reference
        );
    }
    admin.close().await;
    let admin = PgPool::connect(&dsn).await?;
    check(&admin).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>(FK)
            .fetch_all(&admin)
            .await?,
        reference
    );
    for ctx in [c, others[0], others[1]] {
        database::seed_pg_org_and_accounts(
            &admin,
            ctx.tenant_id.as_str(),
            ctx.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    Ok(admin)
}

pub(super) async fn isolation(pool: &PgPool, c: &TenantCtx, others: [&TenantCtx; 2]) -> Check {
    let org = c.org_id.as_str();
    let prologue = |ctx: &TenantCtx| TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false);
    let mut tx = begin_write_tx(pool, &prologue(c)?).await?;
    let protected:i64=sqlx::query_scalar("SELECT count(*) FROM pg_class t WHERE relnamespace='public'::regnamespace
        AND relname IN ('imp_migration_run','imp_subledger_opening','imp_account_map','imp_onec_osv_staging','imp_doc_sync_state','inv_cost_lot','hr_avg_earnings_12m')
        AND current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','USAGE') AND relrowsecurity AND relforcerowsecurity AND row_security_active(t.oid)
        AND has_table_privilege('axioma_app',t.oid,'SELECT') AND has_table_privilege('axioma_app',t.oid,'INSERT')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
          AND permissive='RESTRICTIVE' AND qual LIKE '%org_id%current_org_id%' AND with_check LIKE '%org_id%current_org_id%')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
          AND permissive='RESTRICTIVE' AND qual LIKE '%axioma.tenant_id%' AND with_check LIKE '%axioma.tenant_id%')
        AND EXISTS(SELECT FROM pg_policies WHERE tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
          AND permissive='PERMISSIVE' AND cmd='SELECT' AND qual LIKE '%current_actor_id%')").fetch_one(tx.conn()).await?;
    assert_eq!(protected, 7);
    tx.rollback().await?;
    let wrong_tenant = TenantCtx {
        tenant_id: others[1].tenant_id.clone(),
        ..c.clone()
    };
    let mut scoped = aifina_store_pg::begin_read_tx(pool, &prologue(&wrong_tenant)?).await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM imp_doc_sync_state WHERE org_id=$1")
        .bind(org)
        .fetch_one(scoped.conn())
        .await?;
    assert_eq!(count, 0);
    scoped.rollback().await?;
    for ctx in [c, others[0], others[1]] {
        let own = ctx.org_id == c.org_id;
        let mut tx = begin_write_tx(pool, &prologue(ctx)?).await?;
        let counts: Vec<i64> = sqlx::query_scalar(
            "SELECT ARRAY[
          (SELECT count(*) FROM imp_migration_run WHERE org_id=$1),
          (SELECT count(*) FROM imp_subledger_opening WHERE org_id=$1),
          (SELECT count(*) FROM imp_onec_osv_staging WHERE org_id=$1),
          (SELECT count(*) FROM inv_cost_lot WHERE org_id=$1),
          (SELECT count(*) FROM hr_avg_earnings_12m WHERE org_id=$1),
          (SELECT count(*) FROM imp_doc_sync_state WHERE org_id=$1)]",
        )
        .bind(org)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(counts, if own { [2, 7, 7, 1, 1, 5004] } else { [0; 6] });
        let n = sqlx::query("UPDATE imp_migration_run SET status=status WHERE org_id=$1 AND id=$2")
            .bind(org)
            .bind(RUN)
            .execute(tx.conn())
            .await?
            .rows_affected();
        assert_eq!(n, u64::from(own));
        tx.rollback().await?;
        if own {
            continue;
        }
        for (target, tenant, code) in [
            (org, c.tenant_id.as_str(), "42501"),
            (ctx.org_id.as_str(), ctx.tenant_id.as_str(), "23503"),
        ] {
            let mut tx = begin_write_tx(pool, &prologue(ctx)?).await?;
            let error = sqlx::query(PRIOR_RUN)
                .bind(target)
                .bind(tenant)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("unexpected insert")?;
            assert_eq!(
                error.as_database_error().and_then(|e| e.code()).as_deref(),
                Some(code),
                "{error}"
            );
            tx.rollback().await?;
        }
    }
    Ok(())
}
