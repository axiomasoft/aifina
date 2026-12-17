//! Scoped PG19 provider deadlines, refresh contention and committed QR replay.
#![cfg(test)]

#[expect(
    dead_code,
    reason = "Only historical inputs are shared with the single-claim tests"
)]
#[path = "support/bank_lease.rs"]
mod bank_lease;
#[path = "support/refresh_catalog.rs"]
mod catalog;
#[path = "bank_refresh_pg/installation.rs"]
mod installation;
#[path = "support/journal_host.rs"]
mod journal_host;
use pg_session::client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "support/role_tx.rs"]
mod role_tx;
#[path = "support/bank_delivery.rs"]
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
use serde_json::json;
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const DB: &str = "delivery_live";
const SNAPSHOT: &str = "delivery_snapshot";

#[path = "support/bank_writer.rs"]
mod bank_writer;
use bank_writer::*;

#[path = "support/refresh_contenders.rs"]
mod contenders;

struct Host<'a> {
    pg: &'a TestPg19,
    pool: PgPool,
    store: Arc<PgBankStore>,
    placement_epoch: i64,
}

impl Host<'_> {
    async fn restart(&mut self, c: &TenantCtx) -> Check {
        self.pool.close().await;
        self.pool = open(self.pg, &[c]).await?.0;
        self.store = writer(&self.pool, c, DB, 1).await?;
        Ok(())
    }
    async fn profile(&self, c: &TenantCtx, provider: &str) -> Check {
        let mut tx = role_tx(&self.pool, c, "axioma_app", true).await?;
        assert_eq!(
            sqlx::query(schedule::PROFILE)
                .bind(c.org_id.as_str())
                .bind(provider)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        tx.commit().await?;
        Ok(())
    }
    async fn state(&self, c: &TenantCtx) -> Check<schedule::State> {
        use aifina_store_pg::{TenantPrologueCtx, TenantTx, TenantTxPrologue};
        let ctx = TenantPrologueCtx::from_verified_tenant_ctx(c, self.placement_epoch, false)?;
        let mut tx = TenantTx::begin(&self.pool, TenantTxPrologue::read(ctx)).await?;
        let row = sqlx::query_as(schedule::ROTATION)
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?;
        tx.commit().await?;
        Ok(row)
    }
    async fn restore(&mut self, c: &TenantCtx, w: Box<Reservation>, ack: Reply, at: i64) -> Check {
        self.pool.close().await;
        let control =
            PgPool::connect(&self.pg.dsn("postgres", "postgres", "metadata_admin")).await?;
        sqlx::raw_sql("CREATE DATABASE delivery_snapshot TEMPLATE delivery_live")
            .execute(&control)
            .await?;
        control.close().await;
        self.restart(c).await?;
        assert!(matches!(
            self.store
                .apply(c, Transition::Complete(w, ack), at + 1)
                .await?,
            Progress::Applied
        ));
        let admin = PgPool::connect(&self.pg.dsn(DB, "postgres", "metadata_admin")).await?;
        epoch(&admin, c, 2, false).await?;
        admin.close().await;
        let e = self
            .store
            .apply(c, Transition::Claim(schedule::RACE.into()), at + 15000)
            .await
            .err()
            .ok_or("obsolete placement")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (503, "axioma.sys.placement_fenced")
        );
        self.pool.close().await;
        let admin = PgPool::connect(&self.pg.dsn(SNAPSHOT, "postgres", "metadata_admin")).await?;
        epoch(&admin, c, 3, false).await?;
        admin.close().await;
        self.pool = open_in(self.pg, &[c], SNAPSHOT).await?.0;
        self.placement_epoch = 3;
        self.store = writer(&self.pool, c, SNAPSHOT, 3).await?;
        Ok(())
    }
}

async fn persisted(pool: &PgPool, c: &TenantCtx, job: &str, receipt: &str) -> Check {
    let mut tx = role_tx(pool, c, "axioma_app", true).await?;
    let ticket: (i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(schedule::TICKET)
        .bind(c.org_id.as_str())
        .bind(job)
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(ticket, (1, 1, 1, 2, 1, 1, 4200));
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM cmd_receipt WHERE command_type='bank.generate_sbp_qr'
      AND idempotency_key='metadata-contract-refresh' AND status='COMPLETED'",
    )
    .fetch_all(tx.conn())
    .await?;
    assert_eq!(ids, [receipt]);
    let e = sqlx::query(schedule::DUPLICATE)
        .bind(c.org_id.as_str())
        .execute(tx.conn())
        .await
        .expect_err("QR uniqueness");
    assert_eq!(
        e.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23505")
    );
    tx.rollback().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_ticket_restart_and_refresh_matrix() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("bank-delivery", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let sibling = TenantCtx {
        tenant_id: c.tenant_id.to_owned(),
        ..ctx()
    };
    let peer = ctx();
    let contexts = [&c, &sibling, &peer];
    let (admin, pool, bus, reads) = bootstrap(pg, contexts, 1120000).await?;
    let (job, receipt) = queued(&pool, &c, &bus).await?;
    let g = schedule::Gateway::new("tochka", &job, true);
    let store = writer(&pool, &c, DB, 1).await?;
    schedule::refused(store.as_ref(), &c, &g).await?;
    isolation(&pool, &reads, &store, contexts).await?;
    for actor in [&sibling, &peer] {
        let mut tx = role_tx(&pool, actor, "axioma_app", true).await?;
        sqlx::query(schedule::FOREIGN_QUOTA)
            .bind(actor.org_id.as_str())
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }
    drop((bus, reads, store));
    pool.close().await;
    admin.close().await;
    let (pool, _, _) = open(pg, &contexts).await?;
    let store = writer(&pool, &c, DB, 1).await?;
    schedule::deliver(store.as_ref(), &c, &g).await?;
    persisted(&pool, &c, &job, &receipt).await?;
    drop(store);
    pool.close().await;
    for _ in 0..2 {
        let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
        aifina_store_pg::adapters::tax::migrate(&admin).await?;
        admin.close().await;
    }
    let (pool, base, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(base, placement(&pool, &contexts))?;
    assert_eq!(
        query(&reads, &c, CONNECTIONS, json!({})).await?,
        json!([{"id":CONN,"provider":"tochka"}])
    );
    let replay = bus.dispatch(&c, request()).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id.as_str(), receipt);
    assert_eq!(replay.data["aggregateId"], job);
    assert_eq!(replay.data["status"], "QUEUED");
    persisted(&pool, &c, &job, &receipt).await?;
    for actor in [&sibling, &peer] {
        let mut tx = role_tx(&pool, actor, "axioma_app", true).await?;
        let row: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM bnk_sbp_qr),
          (SELECT count(*) FROM cmd_receipt WHERE command_type='bank.generate_sbp_qr'),
          (SELECT next_ms FROM bnk_provider_quota)",
        )
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(row, (0, 0, i64::MAX));
        let policies: Vec<String> = sqlx::query_scalar("SELECT polname FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid
            WHERE c.oid='cmd_receipt'::regclass AND c.relrowsecurity AND c.relforcerowsecurity
              AND polroles=ARRAY['axioma_app'::regrole::oid] AND polpermissive=(polname<>'axg_tenant') ORDER BY 1")
            .fetch_all(tx.conn()).await?;
        assert_eq!(
            policies,
            [
                "axg_scope_delete",
                "axg_scope_insert",
                "axg_scope_select",
                "axg_scope_update",
                "axg_tenant",
                "studio_overlay_cas",
                "studio_overlay_insert",
            ]
        );
        assert_eq!(sqlx::query("UPDATE cmd_receipt SET updated_at=updated_at WHERE command_type='bank.generate_sbp_qr'")
            .execute(tx.conn()).await?.rows_affected(),0);
        let err=sqlx::query("INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,created_at,updated_at)
            VALUES($1,'cmd_01J00000000000000000000077','bank.generate_sbp_qr','foreign',repeat('0',64),'IN_PROGRESS',1,1)")
            .bind(c.org_id.as_str()).execute(tx.conn()).await.expect_err("foreign receipt");
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
    }
    let store = writer(&pool, &c, DB, 1).await?;
    assert!(matches!(
        process(store.as_ref(), &g.proxy(), &c, schedule::KEY, 5000).await?,
        Progress::Idle
    ));
    g.counts(2, 1);
    let (other, replayed) = command(&bus, &c, qr("contenders")).await?;
    assert!(!replayed);
    drop((bus, reads));
    let mut h = Host {
        pg,
        pool,
        store,
        placement_epoch: 1,
    };
    schedule::quotas(&h, &c, &other).await?;
    contenders::matrix(&mut h, &c, &other).await?;
    h.pool.close().await;
    Ok(())
}
