//! Populated pre-revision CST upgrade and app-role policies.
use super::*;
use aifina_store_pg::{PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL};

const TABLES: &str = "('studio_schema_revision','studio_schema_head','studio_index_job','cst_lines','cst_record','cst_module_link')";

pub(super) async fn inspect(pool: &PgPool) -> Res<Vec<String>> {
    assert!(sqlx::query_scalar::<_,bool>("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER') AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user").fetch_one(pool).await?);
    let paired:i64=sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM pg_class c WHERE relname IN {TABLES}
        AND relnamespace='public'::regnamespace AND relrowsecurity AND relforcerowsecurity
        AND 3=(SELECT count(*) FROM pg_policy WHERE polrelid=c.oid AND polroles=ARRAY['axioma_app'::regrole::oid]
        AND ((polname IN ('axg_tenant','studio_branch') AND NOT polpermissive) OR (polname='axg_scope_select' AND polpermissive)))"))).fetch_one(pool).await?;
    assert_eq!(paired, 6);
    let keys:Vec<String>=sqlx::query_scalar(AssertSqlSafe(format!("SELECT conrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(conkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=conrelid AND attnum=k.a)
        ||'>'||confrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(confkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=confrelid AND attnum=k.a)
        FROM pg_constraint WHERE contype='f' AND convalidated AND conrelid::regclass::text IN {TABLES} ORDER BY 1"))).fetch_all(pool).await?;
    assert_eq!(keys, PARENTS);
    Ok(sqlx::query_scalar(AssertSqlSafe(format!("WITH graph AS (SELECT oid,relname FROM pg_class WHERE relnamespace='public'::regnamespace AND relname IN {TABLES})
     SELECT concat_ws('|',relname,attname,format_type(atttypid,atttypmod),attnotnull) FROM graph g JOIN pg_attribute ON attrelid=g.oid AND attnum>0 AND NOT attisdropped
     UNION ALL SELECT relname||'|'||pg_get_constraintdef(c.oid) FROM graph g JOIN pg_constraint c ON conrelid=g.oid
     UNION ALL SELECT pg_get_indexdef(indexrelid) FROM graph g JOIN pg_index ON indrelid=g.oid ORDER BY 1"))).fetch_all(pool).await?)
}

pub(super) async fn upgrade(admin: &PgPool, c: &TenantCtx, fresh: &[String]) -> Res {
    const PRIOR: &str = "studio_prior";
    sqlx::raw_sql("CREATE DATABASE studio_prior")
        .execute(admin)
        .await?;
    let old = PgPool::connect(&pg()?.dsn(PRIOR, "postgres", "metadata_admin")).await?;
    for ddl in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&old)
            .await?;
    }
    for name in [
        "core_organization",
        "cst_record",
        "studio_schema_revision",
        "studio_schema_head",
    ] {
        let ddl = PG19_SDK_BASELINE_TABLES_RLS_SQL
            .split(&format!("-- Table: public.{name}\n"))
            .nth(1)
            .ok_or("table")?
            .split("-- Table:")
            .next()
            .ok_or("ddl")?;
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&old)
            .await?;
    }
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES ('cur_01J00000000000000000000001','USD','840',2,'HALF_UP','HALF_UP',1)").execute(&old).await?;
    // Existing signed overlays are readable after upgrade even when the
    // global production write guard rejects all new sandbox commands.
    let peers = [ctx(), ctx()];
    let contexts = [c, &peers[0], &peers[1]];
    let bundle = publish(1, 0)?.body["bundle"].take();
    let raw = aifina_core::canonicalize_jcs_string(&bundle)?;
    for (actor, amounts) in contexts
        .iter()
        .zip([&[50, 25][..], &[50, 25, 25], &[51, 25, 24]])
    {
        sqlx::query("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES($1,$2,1,'Fleet','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')").bind(actor.org_id.as_str()).bind(actor.tenant_id.as_str()).execute(&old).await?;
        sqlx::query("INSERT INTO studio_schema_revision(org_id,is_sandbox,module_key,revision_id,bundle_ast_sha256,bundle_jcs)
            VALUES($1,true,'acme.fleet',$2,'sha256:0447fabd0035060c083f639c3f9a271659629bda37e7a6bab5de7c713a8cadcb',$3)")
            .bind(actor.org_id.as_str()).bind(FIRST).bind(&raw).execute(&old).await?;
        sqlx::query("INSERT INTO studio_schema_head(org_id,is_sandbox,module_key,revision_id,generation) VALUES($1,true,'acme.fleet',$2,1)")
            .bind(actor.org_id.as_str()).bind(FIRST).execute(&old).await?;
        for (i, &amount) in amounts.iter().enumerate() {
            let row = waybill(200 + i64::try_from(i)?, amount, false).body;
            sqlx::query("INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at)
                VALUES($1,$2,true,'acme.fleet.waybill',CAST($3 AS TEXT)::jsonb,1,1)")
                .bind(actor.org_id.as_str()).bind(row["id"].as_str().ok_or("row")?)
                .bind(aifina_core::canonicalize_jcs_string(&row["data"])?).execute(&old).await?;
        }
    }
    sqlx::query("INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at) VALUES($1,$2,false,'acme.fleet.vehicle','{\"plate_no\":\"CST-17\"}',1,1)").bind(c.org_id.as_str()).bind(VEHICLE).execute(&old).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&old).await?;
    }
    for actor in contexts {
        database::seed_pg_org_and_accounts(
            &old,
            actor.tenant_id.as_str(),
            actor.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    old.close().await;
    let (pool, _, reads) = journal_host::open_in(pg()?, &contexts, PRIOR).await?;
    assert_eq!(inspect(&pool).await?, fresh);
    assert_eq!(
        journal_host::query(&reads, c, "studio.record", json!({"id":VEHICLE})).await?,
        json!({"plate_no":"CST-17"})
    );
    for (actor, total) in contexts.into_iter().zip(["75", "100", "100"]) {
        assert!(head(&reads, actor).await?.is_null());
        let restricted = TenantCtx {
            read_sensitive: false,
            ..actor.clone()
        };
        with_pg_sandbox_mode(true, async {
            restored(&head(&reads, actor).await?, 1, true)?;
            let filters = || json!({"moduleKey":"acme.fleet","reportKey":"fleet_fuel_burn_report"});
            assert_eq!(
                view(&reads, actor, "studio.report", filters()).await?["fuel_cost_minor"],
                json!({"minor":total,"currency":"USD"})
            );
            assert_eq!(
                view(&reads, &restricted, "studio.report", filters()).await?,
                json!({"fuel_cost_minor":null,"distance_km_scaled11":"0","minutes_scaled11":"0"})
            );
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await?;
    }
    pool.close().await;
    Ok(())
}

pub(super) async fn isolation(pool: &PgPool, c: &TenantCtx, peers: &[&TenantCtx]) -> Res {
    let before = rows(pool, c).await?;
    let branch = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, true)?;
    let mut tx = begin_read_tx(pool, &branch).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM studio_schema_head WHERE org_id=$1")
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?,
        0
    );
    let error = sqlx::query("SELECT axioma.assert_write_admission($1)")
        .bind(c.org_id.as_str())
        .execute(tx.conn())
        .await
        .err()
        .ok_or("sandbox write admission")?;
    assert_eq!(
        error.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("42501")
    );
    tx.rollback().await?;
    for &peer in peers {
        let sandbox = false;
        let mut tx = begin_write_tx(
            pool,
            &TenantPrologueCtx::from_verified_tenant_ctx(peer, 1, sandbox)?,
        )
        .await?;
        let insert = "INSERT INTO studio_index_job(org_id,is_sandbox,entity_key,field_key,build_state) VALUES($1,$2,'custom.control','code','QUEUED_CONCURRENTLY')";
        assert_eq!(
            sqlx::query(insert)
                .bind(peer.org_id.as_str())
                .bind(sandbox)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM studio_index_job WHERE entity_key='custom.control'"
            )
            .fetch_one(tx.conn())
            .await?,
            1
        );
        for table in [
            "studio_schema_head",
            "studio_schema_revision",
            "studio_index_job",
            "cst_record",
            "cst_lines",
            "cst_module_link",
        ] {
            assert_eq!(
                sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                    "SELECT count(*) FROM {table} WHERE org_id=$1 AND NOT is_sandbox"
                )))
                .bind(c.org_id.as_str())
                .fetch_one(tx.conn())
                .await?,
                0
            );
        }
        let err = sqlx::query(insert)
            .bind(c.org_id.as_str())
            .bind(false)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign live job")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
        assert_eq!(rows(pool, c).await?, before);
    }
    Ok(())
}
