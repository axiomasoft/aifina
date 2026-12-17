//! Runtime-role inventory, transactional rollback, operator reservation and cold replay.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "../../aifina-testkit/tests/support/archive_delivery.rs"]
mod delivery;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{
    BusinessDate, CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{adapters::ru_tks::PgDeliveryStore, metadata_database as database, *};
use aifina_testkit::{
    TestPg19,
    archive_evidence_scenario::*,
    archive_retention_scenario::{CONTROL, Res, VIEW, seal},
    document_scenario::Call,
};
use journal_host::*;
use licensed_bus::{activate_license, licensed_bus};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

const DB: &str = "archive_evidence";
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
fn envelope(c: Call) -> CommandEnvelope {
    CommandEnvelope {
        command_key: c.key.into(),
        idempotency_key: c.idempotency,
        payload: c.body,
    }
}
async fn schema(pool: &PgPool) -> Res {
    let mut keys:Vec<String>=sqlx::query_scalar("SELECT conrelid::regclass::text||':'||
 (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(conkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=conrelid AND attnum=k.a)
 ||'>'||confrelid::regclass::text||':'||
 (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(confkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=confrelid AND attnum=k.a)
 FROM pg_constraint WHERE contype='f' AND convalidated AND conrelid::regclass::text IN
 ('doc_archive_evidence','ru_tks_demand_archive_response','ru_tks_demand_archive_item')").fetch_all(pool).await?;
    keys.sort();
    assert_eq!(keys, KEYS);
    let protected:i64=sqlx::query_scalar("SELECT count(*) FROM pg_class c WHERE relname IN
 ('doc_archive_evidence','ru_tks_demand_archive_response','ru_tks_demand_archive_item')
 AND relrowsecurity AND relforcerowsecurity
 AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid AND polname='axg_tenant' AND NOT polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])
 AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid AND polname='axg_scope_select' AND polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])").fetch_one(pool).await?;
    assert_eq!(protected, 3);
    let runtime: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER')
 AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(pool)
    .await?;
    assert!(runtime);
    Ok(())
}
async fn fixture(pool: &PgPool, c: &TenantCtx, sql: String) -> Res {
    let mut tx = begin_write_tx(pool, &scope(c)?).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}
async fn snapshot(pool: &PgPool, c: &TenantCtx) -> Res<Vec<String>> {
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    pending(
        sqlx::query_as(SCHEDULE)
            .bind(c.org_id.as_str())
            .fetch_all(tx.conn())
            .await?,
    )?;
    let rows=sqlx::query_scalar("SELECT row_to_json(i)::text FROM ru_tks_demand_archive_item i WHERE org_id=$1
 UNION ALL SELECT row_to_json(r)::text FROM ru_tks_demand_archive_response r WHERE org_id=$1
 UNION ALL SELECT row_to_json(e)::text FROM sys_outbox e WHERE org_id=$1 AND topic LIKE 'ru.tks.%' ORDER BY 1").bind(c.org_id.as_str()).fetch_all(tx.conn()).await?;
    tx.commit().await?;
    Ok(rows)
}
async fn cut(bus: &crate::pg_session::SessionBus, c: &TenantCtx) -> Res {
    let hook: PgTx2Hook = Arc::new(|tx| {
        Box::pin(async move {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM sys_outbox WHERE topic='ru.tks.archive.prepared'",
            )
            .fetch_one(tx.conn())
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            assert_eq!(count, 1);
            Err(PgStoreError::Metadata(
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "after inventory")
                    .with_status(503),
            ))
        })
    });
    let err = with_pg_tx_hook(hook, bus.dispatch(c, envelope(package(DEMAND, "build"))))
        .await
        .err()
        .ok_or("cut")?;
    assert_eq!(
        (err.status, err.code.as_str(), err.detail.as_str()),
        (503, "aifina.infra.upstream_unavailable", "after inventory")
    );
    Ok(())
}
async fn isolated(
    pool: &PgPool,
    bus: &crate::pg_session::SessionBus,
    q: &PgSemanticQuery,
    c: &TenantCtx,
    owner: &TenantCtx,
) -> Res {
    let before = snapshot(pool, owner).await?;
    command(bus, c, seal(CONTROL, "control")).await?;
    let r = bus
        .dispatch(c, envelope(package(OTHER, "control-package")))
        .await?;
    let data = r.data.get("data").unwrap_or(&r.data);
    assert_eq!(data["aggregateId"], OTHER);
    assert_eq!(
        query(
            q,
            c,
            "ru.tks.prepare",
            json!({"returnId":data["submissionId"]})
        )
        .await?["formKnd"],
        "1184076"
    );
    let e = bus
        .dispatch(c, envelope(package(DEMAND, "foreign")))
        .await
        .err()
        .ok_or("foreign package")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    let mut tx = begin_write_tx(pool, &scope(c)?).await?;
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ru_tks_demand_archive_response WHERE org_id=$1")
            .bind(owner.org_id.as_str())
            .fetch_one(tx.conn())
            .await?;
    assert_eq!(n, 0);
    let err=sqlx::query("INSERT INTO ru_tks_demand_archive_response(org_id,id,demand_id,fns_authority_code,form_knd,inventory_sha256,notification_due_on,submitted_at_ms)
 VALUES($1,'tax_01J00000000000000000000999',$2,'7701','1184076',decode(repeat('00',32),'hex'),'2026-03-07',1)").bind(owner.org_id.as_str()).bind(DEMAND).execute(tx.conn()).await.err().ok_or("accepted foreign write")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("42501"),
        "{err}"
    );
    tx.rollback().await?;
    assert_eq!(snapshot(pool, owner).await?, before);
    Ok(())
}
#[tokio::test]
async fn operator_receipt() -> Res {
    if delivery::configured("operator_receipt")? {
        return Ok(());
    }
    static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = PG
        .get_or_init(|| TestPg19::start("archive-evidence", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let (c, mut sibling, foreign) = (ctx(), ctx(), ctx());
    sibling.tenant_id = c.tenant_id.to_owned();
    let all = [&c, &sibling, &foreign];
    let day =
        BusinessDate::from_utc_ms(jiff::Timestamp::now().as_millisecond())?.checked_add_days(-7)?;
    let admin = initialize(pg, &all).await?;
    let start = async || -> Res<_> {
        let (pool, bus, q) = open(pg, &all).await?;
        let bus = pg_session::SessionBus::new(bus, placement(&pool, &all))?;
        schema(&pool).await?;
        Ok((pool, bus, q))
    };
    let (pool, bus, q) = start().await?;
    sqlx::raw_sql(BEFORE).execute(&admin).await?;
    sqlx::raw_sql(AssertSqlSafe(calendar(day)?))
        .execute(&admin)
        .await?;
    for who in all {
        let owner = who.org_id == c.org_id;
        let mut sql = inbound(&who.org_id, if owner { DEMAND } else { OTHER }, day, true)?;
        if owner {
            sql += &timestamp(who, true);
        }
        fixture(&admin, who, sql).await?;
    }
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        schema(&pool).await?;
    }
    for who in all {
        activate_license(&bus, who, 42).await?;
    }
    originals(
        async |call| Ok(command(&bus, &c, call).await?.0),
        async |id: &str| Ok(query(&q, &c, VIEW, json!({"id":id})).await?),
    )
    .await?;
    fixture(&admin, &c, history(&c.org_id, true)?).await?;
    let before = snapshot(&pool, &c).await?;
    cut(&bus, &c).await?;
    assert_eq!(snapshot(&pool, &c).await?, before);
    pool.close().await;
    admin.close().await;
    let (pool, bus, q) = start().await?;
    for other in [&sibling, &foreign] {
        isolated(&pool, &bus, &q, other, &c).await?;
    }
    let run = || bus.dispatch(&c, envelope(package(DEMAND, "build")));
    let r = run().await?;
    assert!(!r.idempotency_replayed);
    CommandReceiptId::parse(r.cmd_receipt_id.as_str())?;
    let data = r.data.get("data").unwrap_or(&r.data);
    let (id, hash) = inspect(data)?;
    let snap = snapshot(&pool, &c).await?;
    pool.close().await;
    let (pool, bus, _) = start().await?;
    let again = bus.dispatch(&c, envelope(package(DEMAND, "build"))).await?;
    assert!(again.idempotency_replayed);
    assert_eq!(again.cmd_receipt_id, r.cmd_receipt_id);
    assert_eq!(
        canonicalize_jcs_bytes(&again.data)?,
        canonicalize_jcs_bytes(&r.data)?
    );
    assert_eq!(snapshot(&pool, &c).await?, snap);
    let (web, app) = http::open_http_host(
        pg,
        DB,
        &c,
        placement,
        licensed_bus,
        &[("chief", "chief_accountant")],
        |_| {},
    )
    .await?;
    let (status, _, raw) = http::http_post_as(
        &app,
        "chief",
        &format!("/api/v1/tax/returns/{id}/submit"),
        "unapproved-inventory",
        &json!({"authorityCode":"7701","signatureB64":"AwQ="}),
    )
    .await?;
    let problem: Value = serde_json::from_slice(&raw)?;
    assert_eq!(status.as_u16(), 403, "{problem}");
    assert_eq!(problem["status"], 403);
    assert_eq!(problem["code"], "aifina.auth.ai_execution_forbidden");
    assert_eq!(raw, canonicalize_jcs_bytes(&problem)?);
    drop(app);
    web.close().await;
    assert_eq!(snapshot(&pool, &c).await?, snap);
    let now = jiff::Timestamp::now().as_millisecond();
    fixture(
        &pool,
        &c,
        signer(
            &c,
            data["digestToSign"].as_str().ok_or("digest")?,
            now,
            true,
        )?,
    )
    .await?;
    let call = submit(&id, "approved");
    let receipt = delivery::approved(&c, &call.body, now)?
        .run(bus.dispatch(&c, envelope(call)))
        .await?;
    assert_eq!(
        receipt.data.get("data").unwrap_or(&receipt.data),
        &json!({"aggregateId":id,"status":"QUEUED"})
    );
    let bucket = Arc::new(PerOrgTokenBucket::new());
    let router = placement(&pool, &all);
    delivery::claim(&PgDeliveryStore(&router, &bucket), &c, &id, now).await?;
    pool.close().await;
    let (pool, _, q) = start().await?;
    let router = placement(&pool, &all);
    let cas = PgFileCustody::new(router.to_owned(), bucket.to_owned());
    let pdo = with_pg_custody_context(
        c.to_owned(),
        false,
        delivery::reconcile(&PgDeliveryStore(&router, &bucket), &c, &id, &cas, now),
    )
    .await?;
    let after = snapshot(&pool, &c).await?;
    assert_eq!(
        query(&q, &c, "ru.tks.pdo", json!({"submissionId":id})).await?,
        pdo
    );
    pool.close().await;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
    }
    admin.close().await;
    let (pool, _, _) = start().await?;
    assert_eq!(snapshot(&pool, &c).await?, after);
    let mut tx = begin_read_tx(&pool, &scope(&c)?).await?;
    let rows = sqlx::query_as(RESPONSE)
        .bind(c.org_id.as_str())
        .bind(id.as_str())
        .fetch_all(tx.conn())
        .await?;
    accepted(
        rows,
        &day.checked_add_days(2)?.to_string(),
        now / 1000 * 1000,
    );
    let saved:String=sqlx::query_scalar("SELECT encode(inventory_sha256,'hex') FROM ru_tks_demand_archive_response WHERE org_id=$1 AND id=$2").bind(c.org_id.as_str()).bind(id.as_str()).fetch_one(tx.conn()).await?;
    assert_eq!(saved, hash);
    tx.commit().await?;
    pool.close().await;
    Ok(())
}
