//! Real PG19 bank queue, fenced placement, journal recovery and physical database snapshot.
#![cfg(test)]

#[expect(
    dead_code,
    reason = "Only historical inputs are shared with the single-claim tests"
)]
#[path = "support/bank_lease.rs"]
mod bank_lease;
#[path = "support/refresh_catalog.rs"]
mod catalog;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
#[path = "bank_refresh_pg/installation.rs"]
mod installation;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/role_tx.rs"]
mod role_tx;
#[path = "support/refresh_schedule.rs"]
mod schedule;

use aifina_core::{TenantCtx, TenantId};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PerOrgTokenBucket, PgPool, PgStoreError, metadata_database as database, treasury::PgBankStore,
    with_pg_pre_commit_guard,
};
use aifina_store_sqlite::engines::bank::storage::CONNECTIONS;
use aifina_testkit::TestPg19;
use aifina_treasury::sync_worker::*;
use bank_lease::{CONN, Check, qr};
use journal_host::*;
use licensed_bus::*;
use role_tx::role_tx;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const DB: &str = "refresh_live";
const SNAPSHOT: &str = "refresh_snapshot";

async fn epoch(admin: &PgPool, c: &TenantCtx, n: i64, freeze: bool) -> Check {
    database::seed_pg_org_and_accounts(
        admin,
        c.tenant_id.as_str(),
        c.org_id.as_str(),
        n,
        if freeze { "DRAINING_FREEZE" } else { "ACTIVE" },
        freeze,
    )
    .await?;
    Ok(())
}
async fn writer(pool: &PgPool, c: &TenantCtx, db: &str, n: i64) -> Check<Arc<PgBankStore>> {
    let router = placement_in(pool, &[c], db);
    let mut route = router.resolve(c.org_id.as_str()).await?;
    route.placement_epoch = n;
    router.seed_l1_route(route);
    Ok(Arc::new(PgBankStore(
        router,
        Arc::new(PerOrgTokenBucket::new()),
    )))
}
async fn state(pool: &PgPool, c: &TenantCtx, job: &str) -> Check<schedule::State> {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let result = sqlx::query_as(schedule::STATE)
        .bind(c.org_id.as_str())
        .bind(job)
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(result)
}
fn request() -> CommandEnvelope {
    let call = qr("refresh");
    CommandEnvelope {
        command_key: call.key.into(),
        idempotency_key: call.idempotency,
        payload: call.body,
    }
}
async fn unavailable(pg: &TestPg19, c: &TenantCtx) -> Check {
    let (pool, app) = http_host::host(pg, c).await?;
    let (status, replay, body) = http_host::post(
        &app,
        "/api/v1/bank/sbp/qr",
        "metadata-contract-no-gateway",
        &qr("http").body,
    )
    .await?;
    let p: Value = serde_json::from_slice(&body)?;
    assert_eq!(status.as_u16(), 503, "{p}");
    assert!(!replay);
    assert_eq!(p["status"], 503);
    assert_eq!(p["code"], "aifina.bank.unavailable");
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn sixteen_contenders_ambiguous_exchange_handover_and_database_restore() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let sibling = TenantCtx {
        tenant_id: c.tenant_id.clone(),
        ..ctx()
    };
    let peer = ctx();
    let contexts = [&c, &sibling, &peer];
    let admin = initialize(pg, &contexts).await?;
    installation::history(pg, &admin, &c).await?;
    let mut tx = role_tx(&admin, &c, "postgres", true).await?;
    sqlx::raw_sql(AssertSqlSafe(bank_lease::parents(c.org_id.as_str())))
        .execute(tx.conn())
        .await?;
    sqlx::query("UPDATE bnk_connection SET expires_at_ms=121001 WHERE org_id=$1")
        .bind(c.org_id.as_str())
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let (pool, base, reads) = open(pg, &contexts).await?;
    let bus = licensed_bus(base, placement(&pool, &contexts))?;
    let author = TenantCtx {
        active_role_id: "org_admin".into(),
        ..c.clone()
    };
    activate_license(&bus, &author, 1).await?;
    unavailable(pg, &c).await?;
    let err = with_pg_pre_commit_guard(
        Arc::new(|| Box::pin(async { Err(PgStoreError::Backend("bank precommit".into())) })),
        bus.dispatch(&c, request()),
    )
    .await
    .err()
    .ok_or("commit")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (503, "axioma.infra.upstream_unavailable")
    );
    let mut tx = role_tx(&pool, &c, "axioma_app", false).await?;
    let effects: (i64,i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM bnk_sync_job),
         (SELECT count(*) FROM cmd_receipt WHERE command_type='bank.generate_sbp_qr' AND status='COMPLETED')"
    ).fetch_one(tx.conn()).await?;
    assert_eq!(effects, (0, 0));
    tx.commit().await?;
    drop(bus.dispatch(&c, request()).await?);
    let replay = bus.dispatch(&c, request()).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.data["status"], "QUEUED");
    let job = replay.data["aggregateId"].as_str().ok_or("job")?;
    let store = writer(&pool, &c, DB, 1).await?;
    let g =
        schedule::exercise(store.clone(), &c, job, async || state(&pool, &c, job).await).await?;
    installation::scope(&pool, &c, [&sibling, &peer]).await?;
    for other in [&sibling, &peer] {
        assert_eq!(
            query(&reads, other, CONNECTIONS, json!({})).await?,
            json!([])
        );
    }
    let wrong = TenantCtx {
        tenant_id: TenantId::generate(),
        ..c.clone()
    };
    let e = store
        .apply(&wrong, Transition::Claim(schedule::KEY.into()), 195000)
        .await
        .err()
        .ok_or("tenant")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "axioma.authz.access_denied")
    );
    drop((bus, reads, store));
    pool.close().await;
    admin.close().await;

    let control = PgPool::connect(&pg.dsn("postgres", "postgres", "metadata_admin")).await?;
    sqlx::raw_sql("CREATE DATABASE refresh_snapshot TEMPLATE refresh_live")
        .execute(&control)
        .await?;
    control.close().await;
    for (db, n) in [(DB, 2), (SNAPSHOT, 3)] {
        let admin = PgPool::connect(&pg.dsn(db, "postgres", "metadata_admin")).await?;
        let (pool, base, reads) = open_in(pg, &contexts, db).await?;
        let restored = db == SNAPSHOT;
        if !restored {
            let bus = licensed_bus(base, placement(&pool, &contexts))?;
            let again = bus.dispatch(&c, request()).await?;
            assert!(again.idempotency_replayed);
            assert_eq!(again.cmd_receipt_id, replay.cmd_receipt_id);
            assert_eq!(again.data["aggregateId"], job);
            let mut tx = role_tx(&pool, &c, "axioma_app", false).await?;
            let receipts: Vec<String> = sqlx::query_scalar(
                "SELECT id FROM cmd_receipt WHERE command_type='bank.generate_sbp_qr'
                 AND status='COMPLETED' AND idempotency_key='metadata-contract-refresh'",
            )
            .fetch_all(tx.conn())
            .await?;
            assert_eq!(receipts, [again.cmd_receipt_id.as_str()]);
            tx.commit().await?;
            assert_eq!(
                query(&reads, &c, CONNECTIONS, json!({})).await?,
                json!([{"id":CONN,"provider":"tochka"}])
            );
            assert_eq!(state(&pool, &c, job).await?, schedule::pending());
            let old = writer(&pool, &c, db, 1).await?;
            let w = schedule::restarted(old.as_ref(), &c, &g).await?;
            epoch(&admin, &c, 1, true).await?;
            let frozen = writer(&pool, &c, db, 1).await?;
            let e = frozen
                .apply(&c, Transition::Admit(w.clone()), 210001)
                .await
                .err()
                .ok_or("frozen placement")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                (503, "axioma.sys.placement_fenced")
            );
            epoch(&admin, &c, n, false).await?;
            schedule::fenced(
                old.as_ref(),
                &c,
                &g,
                w,
                (503, "axioma.sys.placement_fenced"),
            )
            .await?;
        } else {
            epoch(&admin, &c, n, false).await?;
        }
        let next = writer(&pool, &c, db, n).await?;
        schedule::reconcile(next.as_ref(), &c, &g, restored, async || {
            state(&pool, &c, job).await
        })
        .await?;
        let mut tx = role_tx(&pool, &c, "axioma_app", false).await?;
        let n: i64 = sqlx::query_scalar(schedule::RECOVERED)
            .bind(c.org_id.as_str())
            .bind(job)
            .fetch_one(tx.conn())
            .await?;
        assert_eq!(n, 1);
        tx.commit().await?;
        drop((reads, next));
        pool.close().await;
        admin.close().await;
    }
    Ok(())
}
