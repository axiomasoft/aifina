//! Production command, HTTP lease recovery and app-role isolation on PG19.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "posting_recovery_pg/catalog.rs"]
mod catalog;
#[path = "posting_recovery_pg/enrichment.rs"]
mod enrichment;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{
    CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_store_pg::{
    PgPool, PgStoreError, TenantPrologueCtx, begin_read_tx, begin_write_tx,
    metadata_database as database, with_pg_tx_hook,
};
use aifina_store_sqlite::adapters::metadata::posting_hooks::trace_savepoint;
use aifina_testkit::{TestPg19, document_scenario::Call, posting_recovery_scenario::*};
use axum::{Router, body::Bytes};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

const DB: &str = "posting_recovery";
const PATH: &str = "/api/v1/metadata/commands/doc.primary.post";
fn pg() -> Res<&'static TestPg19> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    Ok(INSTANCE
        .get_or_init(|| TestPg19::start("posting", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
async fn batch(admin: &PgPool, sql: String) -> Res {
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(admin).await?;
    Ok(())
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
async fn check(
    pool: &PgPool,
    c: &TenantCtx,
    id: &str,
    receipt: Option<&str>,
) -> Res<(String, String)> {
    let business = outcome(&rows(pool, c, BUSINESS).await?, id, receipt.is_some())?;
    let ids = rows(pool, c, IDENTITIES).await?;
    let acks=rows(pool,c,"SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key='metadata-contract-recover' AND status='COMPLETED' AND status_code=201").await?;
    let effects = rows(
        pool,
        c,
        "SELECT event_id FROM sys_outbox WHERE org_id=$1 AND topic='doc.primary.post'",
    )
    .await?;
    assert_eq!(acks, receipt.into_iter().collect::<Vec<_>>());
    assert_eq!(effects.len(), acks.len());
    assert_eq!(ids.len(), if receipt.is_some() { 20 } else { 0 });
    Ok((business, jcs_sha256_hex(&(ids, acks, effects))?))
}
async fn app(c: &TenantCtx) -> Res<(PgPool, Router)> {
    Ok(http::open_http_host(
        pg()?,
        DB,
        c,
        journal_host::placement,
        |bus, _| Ok(bus),
        &[("operator", "chief_accountant")],
        |_| {},
    )
    .await?)
}
async fn wire(app: &Router, post: &Call) -> Res<(u16, bool, Bytes)> {
    let (status, replay, bytes) =
        http::http_post_as(app, "operator", PATH, &post.idempotency, &post.body).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(bytes, canonicalize_jcs_bytes(&body)?);
    Ok((status.as_u16(), replay, bytes))
}
async fn interruption(bus: &crate::pg_session::SessionBus, c: &TenantCtx, post: &Call) -> Res {
    let org = c.org_id.to_string();
    const STAGED: &str = "SELECT EXISTS(SELECT FROM doc_header WHERE org_id=$1 AND status='POSTED')
        AND (SELECT count(*) FROM fin_journal_line WHERE org_id=$1)=16
        AND EXISTS(SELECT FROM doc_number_sequence WHERE org_id=$1 AND last_number=1)";
    let stop: aifina_store_pg::PgTx2Hook = Arc::new(move |tx| {
        let org = org.clone();
        Box::pin(async move {
            let staged: bool = sqlx::query_scalar(STAGED)
                .bind(org)
                .fetch_one(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            assert!(staged);
            let failure =
                ProblemDetails::from_code("aifina.runtime.shutting_down", "before_commit")
                    .with_status(503);
            Err(PgStoreError::Metadata(failure))
        })
    });
    let err = with_pg_tx_hook(stop, send(bus, c, post.clone()))
        .await
        .err()
        .ok_or("commit unexpectedly succeeded")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (503, "aifina.runtime.shutting_down")
    );
    Ok(())
}
async fn failures(c: &TenantCtx, post: &Call) -> Res<String> {
    let (pool, router) = app(c).await?;
    let admin = PgPool::connect(&pg()?.dsn(DB, "postgres", "metadata_admin")).await?;
    // A one-connection bus detects a dropped backend or an aborted transaction
    // hidden by the HTTP pool handing the next request a different connection.
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&pg()?.dsn(DB, "aifina_runtime", "metadata_runtime"))
        .await?;
    let bus = aifina_store_pg::PgCommandBus::new(
        journal_host::placement(&single, &[c]),
        Arc::new(aifina_store_pg::PerOrgTokenBucket::new()),
    );
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&single, &[c]))?;
    let backend = async || {
        sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
            .fetch_one(&single)
            .await
    };
    let pid = backend().await?;
    let mut lease = None;
    for (case, status, code) in FAILURES {
        batch(&admin, replace(case)?).await?;
        let direct = Call::new(post.key, "direct", post.body.clone());
        let (result, log) = trace_savepoint(case == Case::Cleanup, send(&bus, c, direct)).await;
        let error = result.err().ok_or("direct post accepted")?;
        assert_eq!(
            (error.status, error.code.as_str(), error.retryable),
            (status, code, case == Case::Epoch),
            "{case:?} {error:?}"
        );
        trace(case, &log);
        assert_eq!(backend().await?, pid);
        assert!(rows(&pool,c,"SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key='metadata-contract-direct'").await?.is_empty());
        let (response, log) = trace_savepoint(case == Case::Cleanup, wire(&router, post)).await;
        let (actual, replay, body) = response?;
        let problem: Value = serde_json::from_slice(&body)?;
        assert_eq!((actual, replay), (status, false), "{case:?} {problem}");
        assert_eq!(problem["code"], code);
        assert_eq!(problem["status"], status);
        assert_eq!(problem["retryable"], case == Case::Epoch);
        if case == Case::Epoch {
            assert_eq!(problem["type"], "urn:axioma:problem:wasm:epoch-timeout");
        }
        trace(case, &log);
        check(&pool, c, DOC, None).await?;
        let expired=rows(&pool,c,"SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key='metadata-contract-recover' AND status='IN_PROGRESS' AND lease_until_epoch_secs=0 AND result_json IS NULL").await?;
        assert_eq!(expired.len(), 1);
        CommandReceiptId::parse(&expired[0])?;
        assert_eq!(
            lease.get_or_insert_with(|| expired[0].to_owned()),
            &expired[0]
        );
    }
    drop(router);
    single.close().await;
    pool.close().await;
    batch(&admin, replace(Case::Healthy)?).await?;
    admin.close().await;
    lease.ok_or_else(|| "missing lease".into())
}
async fn concurrent(
    c: &TenantCtx,
    post: &Call,
    receipt: &str,
    peer: &TenantCtx,
    control: Call,
) -> Res<(Bytes, String)> {
    let (a, left) = app(c).await?;
    let (b, right) = app(c).await?;
    let (pool, bus, _) = journal_host::open(pg()?, &[peer]).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[peer]))?;
    let barrier = tokio::sync::Barrier::new(3);
    let run = async |router: &Router| {
        barrier.wait().await;
        wire(router, post).await
    };
    let (one, two, other) = tokio::join!(run(&left), run(&right), async {
        barrier.wait().await;
        send(&bus, peer, control).await
    });
    let other = other?;
    assert!(!other.idempotency_replayed);
    let (one, two) = (one?, two?);
    let (win, retry) = if one.0 == 201 && !one.1 {
        (one, two)
    } else {
        (two, one)
    };
    assert_eq!((win.0, win.1), (201, false), "{:?}", win.2);
    let body: Value = serde_json::from_slice(&win.2)?;
    assert_eq!(body["meta"]["cmdReceiptId"], receipt);
    assert_eq!(body["data"]["docId"], DOC);
    if retry.0 == 409 {
        let e: Value = serde_json::from_slice(&retry.2)?;
        assert_eq!(e["code"], "aifina.idempotency.command_in_progress");
        assert_eq!(e["status"], 409);
    } else {
        assert_eq!((retry.0, retry.1), (201, true));
        assert_eq!(retry.2, win.2);
    }
    for p in [a, b, pool] {
        p.close().await;
    }
    Ok((win.2, other.cmd_receipt_id.to_string()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authenticated_epoch_recovery_and_paired_isolation() -> Res {
    let c = journal_host::ctx();
    let sibling = TenantCtx {
        tenant_id: c.tenant_id.clone(),
        ..journal_host::ctx()
    };
    let other = journal_host::ctx();
    let serial = journal_host::ctx();
    let primary = journal_host::ctx();
    let contexts = [&c, &sibling, &other, &serial, &primary];
    let admin = journal_host::initialize(pg()?, &contexts).await?;
    let (pool, bus, q) = journal_host::open(pg()?, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let fresh = catalog::inspect(&pool).await?;
    catalog::upgrade(&admin, &c, &fresh).await?;
    primary_route(&admin, &primary).await?;
    batch(&admin, plugins()?).await?;
    for actor in [&c, &sibling, &other, &serial] {
        let mut tx = begin_write_tx(&admin, &scope(actor)?).await?;
        sqlx::raw_sql(AssertSqlSafe(install(&actor.org_id)))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }
    admin.close().await;
    let post = draft(&bus, &c, DOC).await?;
    let control = draft(&bus, &sibling, SIBLING).await?;
    let tenant = draft(&bus, &other, DOC).await?;
    let clean = draft(&bus, &serial, DOC).await?;
    for (actor, foreign, id) in [
        (&c, &control, DOC),
        (&sibling, &post, SIBLING),
        (&other, &control, DOC),
    ] {
        isolated(&bus, &q, actor, foreign).await?;
        check(&pool, actor, id, None).await?;
    }
    let result = send(&bus, &serial, clean).await?;
    assert!(!result.idempotency_replayed);
    let serial_state = check(&pool, &serial, DOC, Some(result.cmd_receipt_id.as_str())).await?;
    enrichment::cancel_before_writer(&bus, &pool, &c, &post).await?;
    interruption(&bus, &c, &post).await?;
    check(&pool, &c, DOC, None).await?;
    assert!(rows(&pool,&c,"SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key='metadata-contract-recover'").await?.is_empty());
    drop((bus, q));
    pool.close().await;
    let receipt = failures(&c, &post).await?;
    let (lost, peer_id) = concurrent(&c, &post, &receipt, &other, tenant).await?;
    let (pool, bus, q) = journal_host::open(pg()?, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let state = check(&pool, &c, DOC, Some(&receipt)).await?;
    assert_eq!(state.0, serial_state.0);
    assert_eq!(check(&pool, &other, DOC, Some(&peer_id)).await?.0, state.0);
    let sibling_id = journal_host::command(&bus, &sibling, control).await?;
    assert!(!sibling_id.1);
    let sibling_receipt=rows(&pool,&sibling,"SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key='metadata-contract-recover'").await?;
    assert_eq!(sibling_receipt.len(), 1);
    check(&pool, &sibling, SIBLING, Some(&sibling_receipt[0])).await?;
    catalog::isolation(&pool, &c, &[&sibling, &other]).await?;
    assert_eq!(
        journal_host::query(&q, &c, "doc.header", json!({"docId":DOC})).await?["total"],
        json!({"minor":"12200000","currency":"USD"})
    );
    pool.close().await;
    let (pool, router) = app(&c).await?;
    let (status, replay, bytes) = wire(&router, &post).await?;
    assert_eq!((status, replay), (201, true));
    assert_eq!(bytes, lost);
    assert_eq!(check(&pool, &c, DOC, Some(&receipt)).await?, state);
    assert_eq!(catalog::inspect(&pool).await?, fresh);
    eprintln!("PG19 serial/recovered business JCS {}", state.0);
    pool.close().await;
    Ok(())
}

async fn primary_route(admin: &PgPool, c: &TenantCtx) -> Res {
    use aifina_testkit::primary_posting_scenario::{self as primary, evidence};
    let org = &c.org_id;
    let mut tx = begin_write_tx(admin, &scope(c)?).await?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "{} UPDATE core_organization SET functional_currency='RUB' WHERE id='{org}'; {}",
        evidence::seed(org),
        evidence::hook(org)?
    )))
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    let key = format!("receipt-{org}");
    let original: String =
        sqlx::query_scalar("SELECT manifest FROM ext_plugin WHERE plugin_key=$1")
            .bind(&key)
            .fetch_one(admin)
            .await?;
    let configure = async |manifest: String| {
        sqlx::query("UPDATE ext_plugin SET manifest=$1 WHERE plugin_key=$2")
            .bind(manifest)
            .bind(&key)
            .execute(admin)
            .await
    };
    assert_eq!(configure(primary_timeout()?).await?.rows_affected(), 1);
    let (pool, router) = app(c).await?;
    let (status, replay, _) = http::http_post_as(
        &router,
        "operator",
        "/api/v1/docs/primary",
        "http-primary-create",
        &primary::draft()?.body,
    )
    .await?;
    assert_eq!((status.as_u16(), replay), (201, false));
    let path = format!("/api/v1/docs/primary/{}/post", primary::DOC);
    let mut post = primary::stock()?;
    post.body.as_object_mut().ok_or("object")?.remove("docId");
    let submit = async |router: &Router| {
        http::http_post_as(router, "operator", &path, &post.idempotency, &post.body).await
    };
    let (status, replay, bytes) = submit(&router).await?;
    let e: ProblemDetails = serde_json::from_slice(&bytes)?;
    assert_eq!(
        (
            status.as_u16(),
            replay,
            e.status,
            e.code.as_str(),
            e.retryable,
            e.same_key
        ),
        (503, false, 503, "INFRA_RETRYABLE", true, true)
    );
    let totals="SELECT 'journal|'||count(*) FROM fin_journal_line WHERE org_id=$1
        UNION ALL SELECT 'events|'||count(*) FROM sys_outbox WHERE org_id=$1 AND topic='docs.post_primary'
        UNION ALL SELECT 'ack|'||count(*) FROM cmd_receipt WHERE org_id=$1 AND idempotency_key='metadata-contract-stock-post' AND status='COMPLETED' ORDER BY 1";
    assert_eq!(
        rows(&pool, c, totals).await?,
        ["ack|0", "events|0", "journal|0"]
    );
    pool.close().await;
    assert_eq!(configure(original).await?.rows_affected(), 1);
    let (pool, router) = app(c).await?;
    let (status, replay, body) = submit(&router).await?;
    assert_eq!((status.as_u16(), replay), (200, false), "{body:?}");
    assert_eq!(
        rows(&pool, c, totals).await?,
        ["ack|1", "events|1", "journal|4"]
    );
    pool.close().await;
    let (pool, router) = app(c).await?;
    let (status, replay, again) = submit(&router).await?;
    assert_eq!((status.as_u16(), replay, again), (200, true, body));
    assert_eq!(
        rows(&pool, c, totals).await?,
        ["ack|1", "events|1", "journal|4"]
    );
    pool.close().await;
    Ok(())
}
