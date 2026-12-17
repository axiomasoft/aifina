//! Real PG19 bank queue, fenced placement, journal recovery and physical database snapshot.
#![cfg(test)]

use pg_session::client as seat_client;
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
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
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

#[path = "support/bank_writer.rs"]
mod bank_writer;
use bank_writer::*;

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
    let (admin, pool, bus, reads) = bootstrap(pg, contexts, 121001).await?;
    unavailable(pg, &c).await?;
    let (job, receipt) = queued(&pool, &c, &bus).await?;
    let job = job.as_str();
    let store = writer(&pool, &c, DB, 1).await?;
    let g =
        schedule::exercise(store.clone(), &c, job, async || state(&pool, &c, job).await).await?;
    isolation(&pool, &reads, &store, contexts).await?;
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
            let bus = pg_session::SessionBus::new(base, placement(&pool, &contexts))?;
            let again = bus.dispatch(&c, request()).await?;
            assert!(again.idempotency_replayed);
            assert_eq!(again.cmd_receipt_id.as_str(), receipt);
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
