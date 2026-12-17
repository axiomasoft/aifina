//! Signed posting, pivot rollback and competing close under runtime FORCE RLS.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[expect(
    dead_code,
    reason = "Shared bank fixture also supplies predecessor catalog checks"
)]
#[path = "support/scenario_bank.rs"]
mod bank;
#[path = "support/scenario_recovery.rs"]
mod evidence;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{PgPool, TenantPrologueCtx, begin_write_tx, metadata_database as database};
use aifina_store_sqlite::adapters::scenario;
use aifina_testkit::{
    TestPg19, document_scenario::Call, journal_fixture::cash_and_receivable_accounts,
    period_scenario,
};
use authenticated_http::{http_post_as, open_http_host};
use axum::{Router, body::Bytes, http::StatusCode};
use bank::*;
use evidence::*;
use journal_host::*;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{sync::OnceLock, time::Duration};

const DB: &str = "scenario_recovery";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const EXECUTE: &str = "/api/v1/bank/scenarios/execute";
const RESUME: &str = "/api/v1/bank/scenarios/resume";
const CLOSE: &str = "/api/v1/metadata/commands/ledger.period.soft_close";
const LIMIT: Duration = Duration::from_secs(30);

async fn host(pg: &TestPg19, c: &TenantCtx) -> Check<(PgPool, Router)> {
    Ok(open_http_host(
        pg,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("operator", "chief_accountant"), ("close", "cfo")],
        |_| {},
    )
    .await?)
}

async fn inspect(pool: &PgPool, c: &TenantCtx, phase: Phase) -> Check<Snapshot> {
    let mut tx = begin_write_tx(
        pool,
        &TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?,
    )
    .await?;
    let snap = Snapshot(
        sqlx::query_as::<_, State>(PROGRESS_SQL)
            .bind(ORG)
            .bind(RUN)
            .fetch_one(tx.conn())
            .await?,
        sqlx::query_as::<_, Record>(STEPS_SQL)
            .bind(ORG)
            .bind(RUN)
            .fetch_all(tx.conn())
            .await?,
        sqlx::query_as::<_, Book>(BOOKS_SQL)
            .bind(ORG)
            .bind(RUN)
            .fetch_all(tx.conn())
            .await?,
    );
    tx.rollback().await?;
    snap.verify(phase)?;
    Ok(snap)
}

type Response = (StatusCode, bool, Bytes);
fn success((status, replayed, raw): Response, retry: bool) -> Check<Value> {
    let body: Value = serde_json::from_slice(&raw)?;
    assert_eq!((status.as_u16(), replayed), (200, retry), "{body}");
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&body)?);
    Ok(body)
}
fn rejected((status, replayed, raw): Response, closed: bool) -> Check {
    let (http, code, urn) = if closed {
        (
            409,
            "aifina.ledger.period_closed",
            "urn:aifina:problem:ledger:period-closed",
        )
    } else {
        (
            422,
            "aifina.validation.invalid_payload",
            "urn:axioma:problem:validation:invalid-payload",
        )
    };
    let body: Value = serde_json::from_slice(&raw)?;
    assert_eq!((status.as_u16(), replayed), (http, false), "{body}");
    assert_eq!(body["status"], http);
    assert_eq!(body["code"], code);
    assert_eq!(body["type"], urn);
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&body)?);
    Ok(())
}

async fn close_month(app: &Router, key: &str, day: &str) -> Check {
    let mut cmd = period_scenario::close();
    cmd.body["periodDate"] = json!(day);
    let (status, replay, raw) = http_post_as(app, "close", CLOSE, key, &cmd.body).await?;
    assert_eq!((status, replay), (StatusCode::CREATED, false), "{raw:?}");
    assert_eq!(
        raw.as_ref(),
        canonicalize_jcs_bytes(&serde_json::from_slice::<Value>(&raw)?)?
    );
    Ok(())
}

async fn race(
    a: &Router,
    b: &Router,
    forward: (&str, &str),
    reverse: (&str, &str),
) -> Check<(Response, Response)> {
    let barrier = tokio::sync::Barrier::new(2);
    let send = async |app: &Router, path: &str, (key, step): (&str, &str)| {
        barrier.wait().await;
        http_post_as(app, "operator", path, key, &cursor(step)).await
    };
    Ok(tokio::time::timeout(LIMIT, async {
        tokio::try_join!(send(a, EXECUTE, forward), send(b, RESUME, reverse))
    })
    .await??)
}

// Hold April until the real close queues, then force compensation to see
// the pre-close calendar and wait behind the closer on a separate session.
async fn close_race(pool: &PgPool, admin: &PgPool, c: &TenantCtx, a: &Router, b: &Router) -> Check {
    let mut gate = begin_write_tx(
        pool,
        &TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?,
    )
    .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("{ORG}:period:RSBU:2026-04"))
        .execute(gate.conn())
        .await?;
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(gate.conn())
        .await?;
    let wait = async |n: i64| -> Check {
        loop {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(DISTINCT w.pid) FROM pg_locks h JOIN pg_locks w
                 USING (locktype,database,classid,objid,objsubid)
                 WHERE h.locktype='advisory' AND h.pid=$1 AND h.granted
                   AND h.mode='ExclusiveLock' AND NOT w.granted",
            )
            .bind(holder)
            .fetch_one(admin)
            .await?;
            if count >= n {
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
    };
    let close = close_month(a, "bank-scenario-close-april", "2026-04-30");
    let reverse = async {
        wait(1).await?;
        let body = success(
            http_post_as(
                b,
                "operator",
                RESUME,
                "bank-scenario-undo-next",
                &cursor(NEXT),
            )
            .await?,
            false,
        )?;
        assert_eq!(body["data"]["status"], "compensating");
        Ok(())
    };
    let release = async {
        wait(2).await?;
        gate.rollback().await?;
        Ok(())
    };
    tokio::time::timeout(LIMIT, async { tokio::try_join!(close, reverse, release) }).await??;
    Ok(())
}

async fn crash_windows(pg: &TestPg19, admin: &PgPool, c: &TenantCtx, prefix: &Snapshot) -> Check {
    sqlx::raw_sql(
        "CREATE FUNCTION stop_pivot() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'stop pivot' USING ERRCODE='P0001'; END $$",
    )
    .execute(admin)
    .await?;
    for (timing, table, code) in STOPS {
        sqlx::raw_sql(AssertSqlSafe(format!(
            "CREATE TRIGGER stop_pivot {timing} ON {table}
            FOR EACH ROW EXECUTE FUNCTION stop_pivot()"
        )))
        .execute(admin)
        .await?;
        let (pool, bus, reads) = open(pg, &[c]).await?;
        let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[c]))?;
        let err = bus
            .dispatch(
                c,
                CommandEnvelope {
                    command_key: scenario::EXECUTE.into(),
                    idempotency_key: "metadata-contract-attempt-pivot".into(),
                    payload: cursor(THIRD),
                },
            )
            .await
            .err()
            .ok_or("pivot committed")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (500, code),
            "{table}: {err:?}"
        );
        assert!(err.detail.contains("stop pivot"), "{err:?}");
        drop((bus, reads));
        pool.close().await;
        sqlx::raw_sql(AssertSqlSafe(format!("DROP TRIGGER stop_pivot ON {table}")))
            .execute(admin)
            .await?;
        let (pool, bus, reads) = open(pg, &[c]).await?;
        let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[c]))?;
        assert_eq!(inspect(&pool, c, Phase::Running).await?, *prefix);
        drop((bus, reads));
        pool.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn pivot_and_cross_book_compensation() -> Check {
    pg_session::CLIENTS
        .scope(Default::default(), recover_pivot())
        .await
}

async fn recover_pivot() -> Check {
    if !child("pivot_and_cross_book_compensation")? {
        return Ok(());
    }
    let pg = PG
        .get_or_init(|| TestPg19::start("scenario-recovery", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let owner = TenantCtx {
        org_id: OrgId::parse(ORG)?,
        ..ctx()
    };
    let c = &owner;
    let peer = ctx();
    let contexts = [c, &peer];
    let admin = initialize(pg, &contexts).await?;
    let batch = signed_batch(c, true, true)?;
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut seed = begin_write_tx(&admin, &prologue).await?;
    sqlx::raw_sql(AssertSqlSafe(cash_and_receivable_accounts(ORG, "USD")))
        .execute(seed.conn())
        .await?;
    for (sql, args) in batch.seed {
        let mut q = sqlx::query(sql);
        for arg in args {
            q = q.bind(arg);
        }
        q.execute(seed.conn()).await?;
    }
    seed.commit().await?;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    command(
        &bus,
        c,
        Call::new(scenario::START, "bank-start", batch.signed),
    )
    .await?;
    drop((bus, reads));
    pool.close().await;
    let (pool, a) = host(pg, c).await?;
    let (other, b) = host(pg, c).await?;
    let (forward, early) = race(
        &a,
        &b,
        ("bank-scenario-next", NEXT),
        ("bank-scenario-early-resume", FIRST),
    )
    .await?;
    success(forward, false)?;
    rejected(early, false)?;
    let prefix = inspect(&pool, c, Phase::Running).await?;
    drop((a, b));
    pool.close().await;
    other.close().await;
    crash_windows(pg, &admin, c, &prefix).await?;

    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    prefix.digest(&reads, c, &peer, 2).await?;
    assert_eq!(
        query(
            &reads,
            c,
            scenario::DIGEST,
            json!({"posted_on":"2026-03-14"})
        )
        .await?["postings"],
        json!([])
    );
    let mut grant = begin_write_tx(&pool, &prologue).await?;
    let changed = sqlx::query(
        "UPDATE agt_autonomy_grants SET engagement_epoch=engagement_epoch+1 WHERE org_id=$1",
    )
    .bind(ORG)
    .execute(grant.conn())
    .await?;
    grant.commit().await?;
    assert_eq!(changed.rows_affected(), 1);
    let pivot = || Call::new(scenario::EXECUTE, "attempt-pivot", cursor(THIRD));
    assert!(!command(&bus, c, pivot()).await?.1);
    drop((bus, reads));
    pool.close().await;

    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let blocked = inspect(&pool, c, Phase::Blocked).await?;
    blocked.preserves(&prefix);
    assert!(command(&bus, c, pivot()).await?.1);
    blocked.digest(&reads, c, &peer, 2).await?;
    drop((bus, reads));
    pool.close().await;
    let (pool, a) = host(pg, c).await?;
    let (other, b) = host(pg, c).await?;
    rejected(
        http_post_as(
            &a,
            "operator",
            EXECUTE,
            "bank-scenario-late-pivot",
            &cursor(THIRD),
        )
        .await?,
        false,
    )?;
    close_month(&a, "bank-scenario-close-march", "2026-03-31").await?;
    rejected(
        http_post_as(
            &a,
            "operator",
            RESUME,
            "bank-scenario-missing-open",
            &cursor(NEXT),
        )
        .await?,
        true,
    )?;
    assert_eq!(inspect(&pool, c, Phase::Blocked).await?, blocked);
    let mut calendar = begin_write_tx(&admin, &prologue).await?;
    sqlx::query(CALENDAR)
        .bind(ORG)
        .bind(c.actor_id.as_str())
        .execute(calendar.conn())
        .await?;
    calendar.commit().await?;
    close_race(&pool, &admin, c, &a, &b).await?;
    drop((a, b));
    pool.close().await;
    other.close().await;

    let (pool, a) = host(pg, c).await?;
    let (other, b) = host(pg, c).await?;
    let partial = inspect(&pool, c, Phase::Partial).await?;
    partial.preserves(&blocked);
    assert_eq!(partial.2[4].4, "2026-05-01");
    let reads = aifina_store_pg::PgSemanticQuery::new(placement(&pool, &contexts));
    partial.digest(&reads, c, &peer, 1).await?;
    let replay = success(
        http_post_as(
            &a,
            "operator",
            RESUME,
            "bank-scenario-undo-next",
            &cursor(NEXT),
        )
        .await?,
        true,
    )?;
    assert_eq!(replay["meta"]["cmdReceiptId"], partial.1[3].4);
    rejected(
        http_post_as(
            &a,
            "operator",
            RESUME,
            "bank-scenario-stale-next",
            &cursor(NEXT),
        )
        .await?,
        false,
    )?;
    let (late, finish) = race(
        &a,
        &b,
        ("bank-scenario-late-while-reversing", THIRD),
        ("bank-scenario-undo-first", FIRST),
    )
    .await?;
    rejected(late, false)?;
    success(finish, false)?;
    drop((reads, a, b));
    pool.close().await;
    other.close().await;

    let (pool, a) = host(pg, c).await?;
    let done = inspect(&pool, c, Phase::Done).await?;
    done.preserves(&partial);
    let replay = success(
        http_post_as(
            &a,
            "operator",
            RESUME,
            "bank-scenario-undo-first",
            &cursor(FIRST),
        )
        .await?,
        true,
    )?;
    assert_eq!(replay["meta"]["cmdReceiptId"], done.1[4].4);
    assert_eq!(inspect(&pool, c, Phase::Done).await?, done);
    let reads = aifina_store_pg::PgSemanticQuery::new(placement(&pool, &contexts));
    done.digest(&reads, c, &peer, 0).await?;
    drop((reads, a));
    pool.close().await;
    admin.close().await;
    Ok(())
}
