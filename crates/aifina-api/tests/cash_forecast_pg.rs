//! Statutory projections through the live PG19 host, including populated migration and replay.
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "support/forecast_cases.rs"]
mod forecast_cases;
#[path = "support/forecast_sources.rs"]
mod forecast_sources;
#[path = "cash_forecast_pg/isolation.rs"]
mod isolation;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "support/role_tx.rs"]
mod role_tx;
#[path = "cash_forecast_pg/transport.rs"]
mod transport;
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PgPool, PgPreCommitGuard, PgSemanticQuery, PgStoreError, PgTx2Hook,
    metadata_database as database, with_pg_pre_commit_guard, with_pg_tx_hook,
};
use aifina_store_sqlite::engines::bank::forecast::{GENERATE, VIEW};
use aifina_testkit::{TestPg19, document_scenario::Call};
use forecast_cases::*;
use forecast_sources::*;
use journal_host::*;
use role_tx::role_tx;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Row};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};

const DB: &str = "cash_forecast";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();

async fn send(
    bus: &dyn CommandBus,
    c: &TenantCtx,
    call: Call,
) -> Result<CommandReceipt, ProblemDetails> {
    bus.dispatch(
        c,
        CommandEnvelope {
            command_key: call.key.into(),
            idempotency_key: call.idempotency,
            payload: call.body,
        },
    )
    .await
}

async fn read(q: &PgSemanticQuery, c: &TenantCtx, filters: Value) -> Result<Value, ProblemDetails> {
    q.execute(
        c,
        QueryRequest {
            view_key: VIEW.into(),
            filters,
            cursor: None,
            limit: 1,
        },
    )
    .await
    .map(|p| p.data)
}

fn refused<T>(result: Result<T, ProblemDetails>, status: u16, code: &str) -> Check {
    let e = result.err().ok_or("unexpected success")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(())
}

#[derive(Debug, PartialEq)]
struct Saved {
    id: String,
    receipt: String,
    wal: String,
}

impl Saved {
    fn check(&self, r: &CommandReceipt) {
        assert_eq!(r.status_code, 201);
        assert_eq!(r.cmd_receipt_id.as_str(), self.receipt);
        assert_eq!(r.data["aggregateId"], self.id);
    }
}

async fn counts(pool: &PgPool, c: &TenantCtx, n: i64) -> Check {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM trs_cash_forecast_snap),
        (SELECT count(*) FROM cmd_receipt WHERE command_type IN ($1,'POST /api/v1/treasury/forecast'))",
    )
    .bind(GENERATE)
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(counts, (n, n));
    tx.commit().await?;
    Ok(())
}

async fn persisted(pool: &PgPool, c: &TenantCtx, count: usize) -> Check<Vec<Saved>> {
    counts(pool, c, i64::try_from(count)?).await?;
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    sealed(
        sqlx::query_as(SEALS)
            .bind(c.org_id.as_str())
            .fetch_all(tx.conn())
            .await?,
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tax_pack_install WHERE status='ACTIVE'")
            .fetch_one(tx.conn())
            .await?,
        1
    );
    let mut saved = Vec::new();
    for case in &EXPECT[..count] {
        let row=sqlx::query("SELECT s.id,r.id receipt,r.result_json,r.commit_wal_lsn,s.daily_series_jcs,s.drilldown_trace_jcs,s.gap_cover_plan_jcs
            FROM cmd_receipt r JOIN trs_cash_forecast_snap s ON s.org_id=r.org_id AND s.id=r.result_json::jsonb->>'aggregateId'
            WHERE r.command_type=$1 AND r.idempotency_key=$2 AND r.status='COMPLETED' AND r.status_code=201
            AND s.as_of_day=$3 AND s.horizon_days=$4 AND s.currency_code='RUB'")
            .bind(GENERATE).bind(case.call().idempotency).bind(case.day).bind(i64::from(case.days)).fetch_one(tx.conn()).await?;
        let entry = Saved {
            id: row.try_get("id")?,
            receipt: row.try_get("receipt")?,
            wal: row.try_get("commit_wal_lsn")?,
        };
        CommandReceiptId::parse(&entry.receipt)?;
        assert_eq!(
            row.try_get::<String, _>("result_json")?,
            canonicalize_jcs_string(&json!({"aggregateId":entry.id}))?
        );
        case.stored(
            row.try_get("daily_series_jcs")?,
            row.try_get("drilldown_trace_jcs")?,
            row.try_get("gap_cover_plan_jcs")?,
        )?;
        saved.push(entry);
    }
    tx.commit().await?;
    Ok(saved)
}

async fn failures(
    pool: &PgPool,
    bus: &crate::pg_session::SessionBus,
    q: &PgSemanticQuery,
    c: &TenantCtx,
    other: &TenantCtx,
) -> Check {
    let mut limited = c.clone();
    limited.visible_direction_ids = "dir_01J00000000000000000000001".into();
    let mut masked = c.clone();
    masked.read_sensitive = false;
    let mut wrong = c.clone();
    wrong.tenant_id = other.tenant_id.clone();
    for (who, code) in [
        (&limited, "aifina.authz.access_denied"),
        (&masked, "aifina.authz.access_denied"),
        (&wrong, "axioma.authz.access_denied"),
    ] {
        for days in [30, 31] {
            let mut call = EXPECT[0].call();
            call.body["horizonDays"] = json!(days);
            refused(read(q, who, call.body.to_owned()).await, 403, code)?;
            let write_code = if who.tenant_id == c.tenant_id {
                code
            } else {
                "SEAT_LEASE_INVALID"
            };
            refused(send(bus, who, call).await, 403, write_code)?;
        }
    }
    refused(
        send(bus, c, EXPECT[0].call()).await,
        409,
        "aifina.treasury.calendar_unavailable",
    )?;
    refused(
        read(q, c, EXPECT[0].filters()).await,
        404,
        "aifina.treasury.forecast_missing",
    )?;
    counts(pool, c, 0).await
}

async fn generate(
    pool: &PgPool,
    bus: &crate::pg_session::SessionBus,
    q: &PgSemanticQuery,
    c: &TenantCtx,
) -> Check<Vec<Saved>> {
    let staged = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&staged);
    let hook: PgTx2Hook = Arc::new(move |tx| {
        let mark = Arc::clone(&observed);
        Box::pin(async move {
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM trs_cash_forecast_snap
                WHERE free_cash_b0_minor=35000000 AND ens_upcoming_reserve_minor=65000000 AND min_balance_p50_minor=-30000000")
                .fetch_one(tx.conn()).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
            assert_eq!(count, 1);
            mark.store(true, Ordering::Release);
            Ok(())
        })
    });
    let guard: PgPreCommitGuard =
        Arc::new(|| Box::pin(async { Err(PgStoreError::Backend("forecast precommit".into())) }));
    let aborted =
        with_pg_pre_commit_guard(guard, with_pg_tx_hook(hook, send(bus, c, EXPECT[0].call())))
            .await;
    assert!(
        staged.load(Ordering::Acquire),
        "no staged snapshot before rollback: {aborted:?}"
    );
    refused(aborted, 503, "axioma.infra.upstream_unavailable")?;
    counts(pool, c, 0).await?;
    let mut saved = Vec::new();
    for (index, pair) in EXPECT.as_chunks::<2>().0.iter().enumerate() {
        let barrier = tokio::sync::Barrier::new(2);
        let race = async || {
            barrier.wait().await;
            send(bus, c, pair[0].call()).await
        };
        let (a, b) = tokio::join!(race(), race());
        let (a, b) = (a?, b?);
        assert_ne!(a.idempotency_replayed, b.idempotency_replayed);
        let mut conflict = pair[0].call();
        conflict.body = pair[1].filters();
        refused(
            send(bus, c, conflict).await,
            422,
            "axioma.idempotency.fingerprint_mismatch",
        )?;
        // Lose the ACK. The receipt and aggregate are recovered independently from the store.
        drop(send(bus, c, pair[1].call()).await?);
        let current = persisted(pool, c, (index + 1) * 2).await?;
        assert_eq!(&current[..saved.len()], saved.as_slice());
        current[index * 2].check(&a);
        current[index * 2].check(&b);
        saved = current;
        for (case, row) in pair.iter().zip(&saved[index * 2..]) {
            case.view(&query(q, c, VIEW, case.filters()).await?, &row.id)?;
        }
        if index < 2 {
            let mut tx = role_tx(pool, c, "axioma_app", true).await?;
            let changed = sqlx::query(
                "UPDATE tax_obligation SET status='PAID' WHERE due_on<$1 AND status='ACCRUED'",
            )
            .bind(EXPECT[(index + 1) * 2].day)
            .execute(tx.conn())
            .await?;
            assert_eq!(changed.rows_affected(), [1, 3][index]);
            tx.commit().await?;
        }
    }
    Ok(saved)
}

async fn reopen(pg: &TestPg19, c: &TenantCtx, saved: &[Saved]) -> Check {
    let (pool, bus, q) = open(pg, &[c]).await?;
    let bus = crate::pg_session::SessionBus::new(bus, placement(&pool, &[c]))?;
    isolation::catalog(&pool).await?;
    assert_eq!(persisted(&pool, c, 6).await?, saved);
    for (case, row) in EXPECT.iter().zip(saved) {
        case.view(&read(&q, c, case.filters()).await?, &row.id)?;
        let replay = send(&bus, c, case.call()).await?;
        assert!(replay.idempotency_replayed);
        row.check(&replay);
        case.view(&read(&q, c, case.filters()).await?, &row.id)?;
    }
    let mut missing = EXPECT[0].filters();
    missing["currency"] = json!("USD");
    refused(
        read(&q, c, missing).await,
        404,
        "aifina.treasury.forecast_missing",
    )?;
    assert_eq!(persisted(&pool, c, 6).await?, saved);
    drop((bus, q));
    pool.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_role_isolation_statutory_series_and_receipt_recovery() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("forecast", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let mut owner = ctx();
    owner.active_role_id = "cfo".into();
    let mut sibling = ctx();
    sibling.tenant_id = owner.tenant_id.clone();
    let other = ctx();
    let contexts = [&owner, &sibling, &other];
    let admin = initialize(pg, &contexts).await?;
    isolation::catalog(&admin).await?;
    sqlx::query(isolation::CURRENCY).execute(&admin).await?;
    let (pool, bus, q) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &contexts))?;
    let (sql, calls) = sources(&owner.org_id, true)?;
    let mut bootstrap = role_tx(&admin, &owner, "postgres", true).await?;
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(bootstrap.conn())
        .await?;
    bootstrap.commit().await?;
    let mut author = owner.clone();
    author.active_role_id = "org_admin".into();
    licensed_bus::activate_license(&bus, &author, 1).await?;
    for call in calls {
        if call.key == "ledger.post_manual_memo" {
            author.active_role_id = "chief_accountant".into();
        }
        command(&bus, &author, call).await?;
    }
    failures(&pool, &bus, &q, &owner, &other).await?;
    sqlx::query(MONDAY_CALENDAR).execute(&admin).await?;
    let saved = generate(&pool, &bus, &q, &owner).await?;
    isolation::check(&admin, &pool, &owner, &[&sibling, &other], 6).await?;
    for peer in [&sibling, &other] {
        let mut who = peer.clone();
        who.active_role_id = "cfo".into();
        let v = read(&q, &who, EXPECT[0].filters()).await?;
        assert_eq!(v["freeCashB0"], money(17));
        assert_eq!(v["id"], "pay_01J00000000000000000000099");
    }
    drop((bus, q));
    pool.close().await;
    for _ in 0..2 {
        aifina_store_pg::adapters::tax::migrate(&admin).await?;
        reopen(pg, &owner, &saved).await?;
    }
    transport::exercise(pg, &owner, &saved).await?;
    isolation::predecessor(pg, &admin, &owner).await?;
    admin.close().await;
    Ok(())
}
