//! Runtime-role EDO delivery, populated migration and replay through independent pools.
#![cfg(test)]
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::TenantCtx;
use aifina_store_pg::{
    PerOrgTokenBucket, PgFileCustody, PgPool, TenantPrologueCtx,
    edo_repo::PgEdoStore,
    metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
    with_pg_custody_context,
};
use aifina_testkit::{TestPg19, edo_delivery_scenario::*};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "../../aifina-testkit/tests/support/edo_delivery.rs"]
mod delivery;
#[path = "metadata_restart/http_host.rs"]
mod http_host;

const DB: &str = "mailboxes";
static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
async fn rows(pool: &PgPool, c: &TenantCtx, sql: &'static str) -> Res<Vec<String>> {
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    let result = sqlx::query_scalar(sql)
        .bind(c.org_id.as_str())
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(result)
}
async fn catalog(pool: &PgPool) -> Res<Vec<String>> {
    let app: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime' AND NOT rolbypassrls AND NOT rolsuper
       AND pg_has_role(current_user,'axioma_app','USAGE') FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(pool)
    .await?;
    assert!(app);
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM pg_class t WHERE relnamespace='public'::regnamespace
      AND relname IN ('doc_edo_envelope','doc_edo_artifact','doc_edo_delivery','doc_edo_sync_cursor') AND relrowsecurity AND relforcerowsecurity
      AND 4=(SELECT count(*) FROM pg_policy p WHERE p.polrelid=t.oid AND p.polroles=ARRAY['axioma_app'::regrole::oid]
        AND ((NOT p.polpermissive AND p.polname='axg_tenant' AND p.polcmd='*') OR
        (p.polpermissive AND p.polname IN ('axg_scope_select','axg_scope_insert','axg_scope_update'))))").fetch_one(pool).await?;
    assert_eq!(count, 4);
    let keys=sqlx::query_scalar::<_,String>("SELECT conrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(conkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=conrelid AND attnum=k.a)
        ||'>'||confrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(confkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=confrelid AND attnum=k.a)
        FROM pg_constraint WHERE contype='f' AND convalidated AND conrelid::regclass::text LIKE 'doc_edo_%' ORDER BY 1").fetch_all(pool).await?;
    assert_eq!(keys, PARENTS);
    Ok(sqlx::query_scalar("SELECT concat_ws('|',c.relname,a.attname,format_type(a.atttypid,a.atttypmod),a.attnotnull)
       FROM pg_class c JOIN pg_attribute a ON c.oid=a.attrelid WHERE c.relname LIKE 'doc_edo_%' AND c.relkind='r' AND a.attnum>0 AND NOT a.attisdropped
       UNION ALL SELECT pg_get_indexdef(indexrelid) FROM pg_index WHERE indrelid::regclass::text LIKE 'doc_edo_%'
       UNION ALL SELECT conrelid::regclass::text||pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid::regclass::text LIKE 'doc_edo_%' ORDER BY 1").fetch_all(pool).await?)
}
async fn upgrade(pg: &TestPg19, admin: &PgPool, c: &TenantCtx) -> Res {
    let (pool, _, _) = open(pg, &[c]).await?;
    let clean = catalog(&pool).await?;
    sqlx::raw_sql(AssertSqlSafe(predecessor(true)?))
        .execute(admin)
        .await?;
    let mut tx = begin_write_tx(&pool, &scope(c)?).await?;
    sqlx::raw_sql(AssertSqlSafe(history(&c.org_id)))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    pool.close().await;
    for pass in 0..=2 {
        if pass > 0 {
            database::apply_dp_ddl(admin).await?;
        }
        let (pool, _, _) = open(pg, &[c]).await?;
        assert_eq!(rows(&pool, c, HISTORY).await?, [PRIOR]);
        if pass > 0 {
            assert_eq!(catalog(&pool).await?, clean);
        }
        pool.close().await;
    }
    Ok(())
}
async fn isolation(pg: &TestPg19, contexts: &[&TenantCtx]) -> Res {
    let owner = contexts[0];
    let (pool, bus, reads) = open(pg, contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, contexts))?;
    let saved = rows(&pool, owner, CURSORS).await?;
    let data = rows(&pool, owner, ROWS).await?;
    for &other in &contexts[1..] {
        let control = sync("SABY", 200);
        let (id, replay) = command(&bus, other, control).await?;
        assert!(!replay);
        assert_eq!(
            rows(&pool, other, PENDING).await?,
            [sync("SABY", 200).idempotency]
        );
        assert_eq!(
            query(&reads, other, "edo.envelopes", json!({})).await?,
            json!([])
        );
        let mut tx = begin_write_tx(&pool, &scope(other)?).await?;
        let visible: i64 = sqlx::query_scalar(
            "SELECT
            (SELECT count(*) FROM doc_edo_envelope WHERE org_id=$1)+
            (SELECT count(*) FROM doc_edo_artifact WHERE org_id=$1)+
            (SELECT count(*) FROM doc_edo_delivery WHERE org_id=$1)+
            (SELECT count(*) FROM doc_edo_sync_cursor WHERE org_id=$1)",
        )
        .bind(owner.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(visible, 0);
        let insert = "INSERT INTO doc_edo_sync_cursor(org_id,id,operator_code,box_id,cursor_token) VALUES($1,$2,'SABY','control','control')";
        assert_eq!(
            sqlx::query(insert)
                .bind(other.org_id.as_str())
                .bind(&id)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        assert_eq!(
            sqlx::query("UPDATE doc_edo_sync_cursor SET cursor_token='alien' WHERE org_id=$1")
                .bind(owner.org_id.as_str())
                .execute(tx.conn())
                .await?
                .rows_affected(),
            0
        );
        let err = sqlx::query(insert)
            .bind(owner.org_id.as_str())
            .bind(&id)
            .execute(tx.conn())
            .await
            .expect_err("foreign cursor");
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
        assert_eq!(rows(&pool, owner, CURSORS).await?, saved);
        assert_eq!(rows(&pool, owner, ROWS).await?, data);
    }
    drop((bus, reads));
    pool.close().await;
    let (pool, app) = http_host::host(pg, owner).await?;
    let (status, _, body) = http_host::post(
        &app,
        "/api/v1/edo/sync/trigger",
        "gateway-not-installed",
        &sync("SABY", 0).body,
    )
    .await?;
    assert_eq!(status, 503, "{}", String::from_utf8_lossy(&body));
    let problem: Value = serde_json::from_slice(&body)?;
    assert_eq!(problem["code"], "aifina.edo.unavailable");
    assert_eq!(problem["status"], 503);
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn tenant_mailbox_recovery() -> Res {
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("edo", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let owner = ctx();
    let mut sibling = ctx();
    sibling.tenant_id = owner.tenant_id.clone();
    let foreign = ctx();
    let contexts = [&owner, &sibling, &foreign];
    let admin = initialize(pg, &contexts).await?;
    upgrade(pg, &admin, &owner).await?;
    let root = tempfile::tempdir()?;
    let mut suite = delivery::Suite::default();
    for step in 0..=7 {
        if step == 2 {
            sqlx::raw_sql("CREATE FUNCTION stop_delivery() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'delivery cut'; END $$;
            CREATE TRIGGER stop_delivery AFTER UPDATE ON doc_edo_delivery FOR EACH ROW WHEN (NEW.state='DONE') EXECUTE FUNCTION stop_delivery();").execute(&admin).await?;
        }
        if step == 3 {
            sqlx::raw_sql(
                "DROP TRIGGER stop_delivery ON doc_edo_delivery; DROP FUNCTION stop_delivery();",
            )
            .execute(&admin)
            .await?;
        }
        let (pool, bus, reads) = open(pg, &contexts).await?;
        let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
        let router = placement(&pool, &contexts);
        let gate = Arc::new(PerOrgTokenBucket::new());
        let store = PgEdoStore(router.clone(), gate.clone());
        let cas = PgFileCustody::new(router, gate);
        let h = delivery::Ports {
            ctx: &owner,
            bus: &bus,
            store: &store,
            cas: &cas,
            root: root.path(),
        };
        with_pg_custody_context(
            owner.clone(),
            false,
            suite.step(
                step,
                h,
                async |key: &str, v| query(&reads, &owner, key, v).await,
                async |sql| rows(&pool, &owner, sql).await,
            ),
        )
        .await?;
        drop((bus, reads, store, cas));
        pool.close().await;
    }
    admin.close().await;
    isolation(pg, &contexts).await
}
