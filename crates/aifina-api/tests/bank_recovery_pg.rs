//! Two restarted production hosts reconcile a lost unsigned receipt on authorized activation.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[expect(dead_code, reason = "Use just the authenticated HTTP client")]
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[expect(dead_code, reason = "Shared payment catalog dependencies")]
#[path = "support/bank_catalog.rs"]
mod bank_catalog;
#[expect(dead_code, reason = "Use saved instruction fixtures")]
#[path = "support/bank_day.rs"]
mod bank_day;
#[expect(
    dead_code,
    reason = "Use the production payment fixture without settlement"
)]
#[path = "support/payment_delivery.rs"]
mod delivery;
#[expect(dead_code, reason = "Only the authenticated positive path is needed")]
#[path = "payment_delivery_pg/http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "support/role_tx.rs"]
mod role_tx;
use aifina_core::{TenantCtx, canonicalize_jcs_bytes};
use aifina_store_pg::{PerOrgTokenBucket, PgPool, metadata_database as database};
use aifina_store_sqlite::engines::bank::payment_orders::VIEW;
use aifina_testkit::TestPg19;
use bank_day::{ACCOUNT, Check, ENP, INVALID, order};
use delivery::*;
use journal_host::*;
use licensed_bus::*;
use role_tx::role_tx;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock, atomic::Ordering::SeqCst};
use tower::ServiceExt;
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const DB: &str = "recovery";

async fn activate(app: &axum::Router) -> Check {
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::get("/api/v1/bank/connections")
                .header("Authorization", "Bearer operator")
                .body(axum::body::Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), 200);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_upload_response_is_recovered_by_two_hosts_without_replay() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("bank-recovery", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let admin = initialize(pg, &[&c]).await?;
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING").execute(&admin).await?;
    let (sql, install) = inputs(&c.org_id, true)?;
    let mut tx = role_tx(&admin, &c, "postgres", true).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    admin.close().await;
    let dir = tempfile::tempdir()?;
    let (file, snapshot) = registry(dir.path(), &c.org_id)?;
    std::fs::write(file, canonicalize_jcs_bytes(&snapshot)?)?;
    let bank = Arc::new(Gateway::default());
    bank.lose_ack.store(true, SeqCst);
    let vault = Arc::new(aifina_store_sqlite::os_secret_store::InMemoryOsSecretStore::new());
    let (pool, base, _) = open(pg, &[&c]).await?;
    let bus = pg_session::SessionBus::new(base, placement(&pool, &[&c]))?;
    let author = TenantCtx {
        active_role_id: "org_admin".into(),
        ..c.to_owned()
    };
    activate_license(&bus, &author, 1).await?;
    command(&bus, &author, install).await?;
    assert_eq!(command(&bus, &c, order(true)).await?, (ENP.into(), false));
    let (state, app) = http::host(&pool, &c, dir.path(), &bank, vault.clone()).await?;
    let body = http::proof(&c)?;
    let (status, replay, response) = http::post(&app, "operator", KEY, &body).await?;
    assert_eq!((status, replay), (202, false), "{response}");
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while bank.accepted.load(SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    drop((bus, state, app));
    pool.close().await;
    let (pool, base, q) = open(pg, &[&c]).await?;
    let mut tx = role_tx(&pool, &c, "axioma_app", true).await?;
    assert_eq!(sqlx::query("UPDATE bnk_sync_job SET dispatch_until_ms=1 WHERE state='DISPATCHING' AND dispatch_fence=1 AND id=$1")
        .bind(ENP).execute(tx.conn()).await?.rows_affected(),1);
    sqlx::query("UPDATE bnk_provider_quota SET next_ms=1")
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let (a, first) = http::host(&pool, &c, dir.path(), &bank, vault.clone()).await?;
    let (b, second) = http::host(&pool, &c, dir.path(), &bank, vault).await?;
    tokio::try_join!(activate(&first), activate(&second))?;
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let view = query(&q, &c, VIEW, json!({"orderId":ENP})).await?;
            if view["status"] == "EXPORTED_FOR_HUMAN_SIGN_IN_BANK" {
                assert_eq!(view["externalDraftId"], "external-42");
                assert_eq!(view["bankSignoffUrl"], "https://bank.test/drafts/42");
                return Ok::<_, String>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    let mut tx = role_tx(&pool, &c, "axioma_app", false).await?;
    let facts:(String,i64,i64,i64,i64,i64)=sqlx::query_as(
        "SELECT j.state,j.dispatch_fence,p.paid_minor,l.consumed_minor,
          (SELECT count(*) FROM bnk_statement_tx),(SELECT count(*) FROM fin_journal_entry)
          FROM bnk_sync_job j JOIN trs_payment_request p ON p.org_id=j.org_id AND p.id=j.id
          JOIN trs_bdds_limit l ON l.org_id=p.org_id AND l.id=p.limit_id
          WHERE j.id=$1 AND j.request_jcs NOT LIKE '%humanProof%' AND p.amount_minor=1250050 AND p.currency_code='RUB'")
        .bind(ENP).fetch_one(tx.conn()).await?;
    assert_eq!(facts, ("DONE".into(), 2, 0, 0, 1, 2));
    tx.commit().await?;
    let (status, replay, reply) = http::post(&first, "operator", KEY, &body).await?;
    assert_eq!((status, replay), (202, true), "{reply}");
    assert_eq!(reply["data"]["status"], "QUEUED");
    assert_eq!(
        (
            bank.uploads.load(SeqCst),
            bank.accepted.load(SeqCst),
            bank.lookups.load(SeqCst)
        ),
        (1, 1, 1)
    );
    drop((a, b, first, second, q));
    recover_poll(&pool, base, &c, &bank).await?;
    pool.close().await;
    Ok(())
}

async fn recover_poll(
    pool: &PgPool,
    base: aifina_store_pg::PgCommandBus,
    c: &TenantCtx,
    bank: &Arc<Gateway>,
) -> Check {
    use aifina_treasury::sync_worker::*;
    let router = placement(pool, &[c]);
    let bus = pg_session::SessionBus::new(base, router.clone())?;
    let store = aifina_store_pg::treasury::PgBankStore(router, Arc::new(PerOrgTokenBucket::new()));
    let (job, _) = command(&bus, c, poll("lost")).await?;
    let now = 2_000_000_000_000;
    let proxy = bank.proxy();
    let Progress::Ready(claim) = store
        .apply(c, Transition::Claim("metadata-contract-lost".into()), now)
        .await?
    else {
        return Err("missing poll".into());
    };
    let Progress::Ready(work) = store.apply(c, Transition::Admit(claim), now).await? else {
        return Err("missing admission".into());
    };
    let stale = proxy.exchange(c, &work, now).await?;
    assert!(matches!(
        store
            .apply(c, Transition::Complete(work, stale), now + 15000)
            .await?,
        Progress::Idle
    ));
    sweep(&store, &proxy, c, &mut None, || now + 15000).await?;
    assert_eq!(
        *bank.polls.lock().map_err(|_| "polls")?,
        [job.as_str(), job.as_str()]
    );
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM bnk_sync_job WHERE state='DONE' AND dispatch_fence=2 AND id=$1 AND request_key='metadata-contract-lost'").bind(&job).fetch_one(tx.conn()).await?;
    assert_eq!(n, 1);
    tx.commit().await?;
    // Walk beyond the page boundary in canonical ID order. A busy quota cannot strand later keys.
    for i in 0..33 {
        command(&bus, c, poll(&format!("page-{i}"))).await?;
    }
    let Progress::Page(first) = store.apply(c, Transition::Scan(None), now + 16000).await? else {
        return Err("no page".into());
    };
    assert_eq!(first.len(), 32);
    assert!(
        first
            .windows(2)
            .all(|pair| pair[0].0.as_str() < pair[1].0.as_str())
    );
    let last = &first[31].0;
    let Progress::Page(second) = store
        .apply(c, Transition::Scan(Some(last.to_owned())), now + 16000)
        .await?
    else {
        return Err("no tail".into());
    };
    assert_eq!(second.len(), 1);
    assert!(second[0].0.as_str() > last.as_str());
    Ok(())
}
