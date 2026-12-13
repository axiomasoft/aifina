//! Runtime catalog, tenant denial controls, and a populated predecessor.
use super::*;
use aifina_store_pg::{PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL};

const TABLES: &str = "('doc_header','doc_line','ext_plugin_org','fin_journal_corr_pair','fin_journal_line','fin_entry_seal','cmd_receipt','sys_outbox')";
pub(super) async fn inspect(pool: &PgPool) -> Res<Vec<String>> {
    assert!(sqlx::query_scalar::<_,bool>("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER') AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user").fetch_one(pool).await?);
    let policies:i64=sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM pg_class c WHERE relnamespace='public'::regnamespace AND relname IN {TABLES}
 AND relrowsecurity AND relforcerowsecurity AND 2=(SELECT count(*) FROM pg_policy WHERE polrelid=c.oid AND polroles=ARRAY['axioma_app'::regrole::oid]
 AND ((polname='axg_tenant' AND NOT polpermissive) OR (polname='axg_scope_select' AND polpermissive)))"))).fetch_one(pool).await?;
    assert_eq!(policies, 8);
    let parents:Vec<String>=sqlx::query_scalar("SELECT conrelid::regclass::text||':'||
 (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(conkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=conrelid AND attnum=k.a)
 ||'>'||confrelid::regclass::text||':'||
 (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(confkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=confrelid AND attnum=k.a)
 FROM pg_constraint WHERE contype='f' AND convalidated AND conrelid::regclass::text IN ('doc_header','doc_line','fin_journal_corr_pair','ext_plugin_org') ORDER BY 1").fetch_all(pool).await?;
    assert_eq!(parents, PARENTS);
    Ok(sqlx::query_scalar(AssertSqlSafe(format!("WITH graph AS (SELECT oid,relname FROM pg_class WHERE relnamespace='public'::regnamespace AND relname IN {TABLES})
 SELECT concat_ws('|',relname,attname,format_type(atttypid,atttypmod),attnotnull) FROM graph g JOIN pg_attribute ON attrelid=g.oid AND attnum>0 AND NOT attisdropped
 UNION ALL SELECT relname||'|'||pg_get_constraintdef(c.oid) FROM graph g JOIN pg_constraint c ON conrelid=g.oid
 UNION ALL SELECT pg_get_indexdef(indexrelid) FROM graph g JOIN pg_index ON indrelid=g.oid ORDER BY 1"))).fetch_all(pool).await?)
}

pub(super) async fn upgrade(admin: &PgPool, c: &TenantCtx, fresh: &[String]) -> Res {
    const OLD: &str = "hook_prior";
    sqlx::raw_sql("CREATE DATABASE hook_prior")
        .execute(admin)
        .await?;
    let prior = PgPool::connect(&pg()?.dsn(OLD, "postgres", "metadata_admin")).await?;
    for ddl in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    ] {
        batch(&prior, ddl.into()).await?;
    }
    for name in PRIOR {
        let ddl = PG19_SDK_BASELINE_TABLES_RLS_SQL
            .split(&format!("-- Table: public.{name}\n"))
            .nth(1)
            .ok_or("prior")?
            .split("-- Table:")
            .next()
            .ok_or("ddl")?;
        batch(&prior, ddl.into()).await?;
    }
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
 VALUES ('cur_01J00000000000000000000001','USD','840',2,'HALF_UP','HALF_UP',1)").execute(&prior).await?;
    sqlx::query("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES($1,$2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')").bind(c.org_id.as_str()).bind(c.tenant_id.as_str()).execute(&prior).await?;
    batch(&prior, history(c)?).await?;
    let before = rows(&prior, c, HISTORY).await?;
    assert_eq!(before.len(), 1);
    for _ in 0..2 {
        database::apply_dp_ddl(&prior).await?;
    }
    database::seed_pg_org_and_accounts(
        &prior,
        c.tenant_id.as_str(),
        c.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    prior.close().await;
    let (pool, _, _) = journal_host::open_in(pg()?, &[c], OLD).await?;
    assert_eq!(inspect(&pool).await?, fresh);
    assert_eq!(
        jcs_sha256_hex(&rows(&pool, c, HISTORY).await?)?,
        jcs_sha256_hex(&before)?
    );
    pool.close().await;
    Ok(())
}

pub(super) async fn isolation(pool: &PgPool, c: &TenantCtx, peers: &[&TenantCtx]) -> Res {
    for &peer in peers {
        let mut tx = begin_write_tx(pool, &scope(peer)?).await?;
        let insert = "INSERT INTO ext_plugin_org(id,org_id,created_at,plugin_key,enabled) VALUES('ext_01J00000000000000000000077',$1,0,'control',FALSE)";
        assert_eq!(
            sqlx::query(insert)
                .bind(peer.org_id.as_str())
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        for table in [
            "ext_plugin_org",
            "doc_header",
            "doc_line",
            "fin_journal_line",
            "fin_entry_seal",
            "cmd_receipt",
            "sys_outbox",
        ] {
            let sql = format!("SELECT count(*) FROM {table} WHERE org_id=$1");
            let count = async |tx: &mut aifina_store_pg::TenantTx<'_>, actor: &TenantCtx| {
                sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql.clone()))
                    .bind(actor.org_id.as_str())
                    .fetch_one(tx.conn())
                    .await
            };
            assert!(count(&mut tx, peer).await? > 0);
            assert_eq!(count(&mut tx, c).await?, 0);
        }
        let e = sqlx::query(insert)
            .bind(c.org_id.as_str())
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign activation")?;
        assert_eq!(
            e.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
        for actor in [peer, c] {
            assert_eq!(
                rows(
                    pool,
                    actor,
                    "SELECT plugin_key FROM ext_plugin_org WHERE org_id=$1 ORDER BY 1"
                )
                .await?,
                ["hook-1", "hook-2", "hook-3"]
            );
        }
    }
    Ok(())
}
