//! Real PG19 approval races, independent debit allocation and restart under FORCE RLS.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "support/treasury_catalog.rs"]
mod catalog;
#[path = "treasury_commitments_pg/installation.rs"]
mod installation;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "support/role_tx.rs"]
mod role_tx;
#[path = "support/treasury_commitments.rs"]
mod scenario;
#[path = "treasury_commitments_pg/transport.rs"]
mod transport;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PgPool, PgPreCommitGuard, PgSemanticQuery, PgStoreError, PgTx2Hook,
    metadata_database as database, with_pg_pre_commit_guard, with_pg_tx_hook,
};
use aifina_store_sqlite::engines::bank::treasury_requests::{
    AUTHORIZATION, BINDING, CALENDAR, LIMITS, PREFLIGHT_DIR,
};
use aifina_testkit::{TestPg19, document_scenario::Call};
use journal_host::*;
use licensed_bus::*;
use role_tx::role_tx;
use scenario::*;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use transport::post;
type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DB: &str = "treasury_commitments";
const ROLE: &str = "axioma_app";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();

async fn send(
    bus: &crate::pg_session::SessionBus,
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
fn denied<T>(result: Result<T, ProblemDetails>, status: u16, code: &str) -> Check {
    let e = result.err().ok_or("unexpected success")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(())
}
async fn counts(pool: &PgPool, c: &TenantCtx, checks: Vec<(String, i64)>) -> Check {
    let mut tx = role_tx(pool, c, ROLE, false).await?;
    for (sql, n) in checks {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql.as_str()))
                .fetch_one(tx.conn())
                .await?,
            n,
            "{sql}"
        );
    }
    tx.commit().await?;
    Ok(())
}
async fn fixture(pool: &PgPool, c: &TenantCtx, sql: String) -> Check {
    let mut tx = role_tx(pool, c, ROLE, true).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}
async fn rollback(
    admin: &PgPool,
    pool: &PgPool,
    c: &TenantCtx,
    app: &axum::Router,
) -> Check<String> {
    sqlx::raw_sql("CREATE FUNCTION fail_audit() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'audit failure'; END $$;
        CREATE TRIGGER reject_audit BEFORE INSERT ON sys_audit_record FOR EACH ROW
        WHEN (NEW.action='authz.sod.advisory_bypass' AND NEW.object_type='trs_payment_request') EXECUTE FUNCTION fail_audit()").execute(admin).await?;
    let unchanged = async || {
        let mut checks = rolled_back();
        checks.push(("SELECT count(*) FROM cmd_receipt WHERE idempotency_key='metadata-contract-approve-41' AND status='COMPLETED' AND status_code=200".into(),0));
        counts(pool, c, checks).await
    };
    post(app, AUDIT, 500, "aifina.tax.storage_error", false).await?;
    unchanged().await?;
    sqlx::raw_sql("DROP TRIGGER reject_audit ON sys_audit_record; DROP FUNCTION fail_audit()")
        .execute(admin)
        .await?;
    let staged = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&staged);
    let hook: PgTx2Hook = Arc::new(move |tx| {
        let staged = Arc::clone(&observed);
        Box::pin(async move {
            let (state, reserved, audits, instructions, orders): (String, i64, i64, i64, i64) =
                sqlx::query_as(
                    "SELECT r.state, l.reserved_minor,
                        (SELECT count(*) FROM sys_audit_record WHERE object_id=$1
                            AND action='authz.sod.advisory_bypass' AND object_type='trs_payment_request'),
                        (SELECT count(*) FROM trs_payment_instruction WHERE id=$1),
                        (SELECT count(*) FROM bnk_payment_order_58n WHERE id=$1)
                     FROM trs_payment_request r JOIN trs_bdds_limit l
                       ON l.org_id=r.org_id AND l.id=r.limit_id
                     WHERE r.id=$1 AND l.id=$2",
                )
                .bind(pay(AUDIT))
                .bind(EXTRA)
                .fetch_one(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            assert_eq!(state, "APPROVED_IN_CALENDAR");
            assert_eq!(reserved, 100);
            assert_eq!((audits, instructions, orders), (1, 1, 1));
            staged.store(true, Ordering::Release);
            Ok(())
        })
    });
    // TX1 must commit its lease. Reject TX2 only after the receipt CAS succeeds.
    let rejected = Arc::new(AtomicBool::new(false));
    let mark_rejected = Arc::clone(&rejected);
    let ready = Arc::clone(&staged);
    let guard: PgPreCommitGuard = Arc::new(move || {
        if ready.load(Ordering::Acquire) {
            mark_rejected.store(true, Ordering::Release);
            Box::pin(async { Err(PgStoreError::Backend("precommit".into())) })
        } else {
            Box::pin(async { Ok(Vec::new()) })
        }
    });
    let attempt = post(app, AUDIT, 503, "axioma.infra.upstream_unavailable", false);
    let guarded = with_pg_pre_commit_guard(Arc::clone(&guard), with_pg_tx_hook(hook, attempt));
    transport::APPROVAL_FAULT.scope(guard, guarded).await?;
    assert!(staged.load(Ordering::Acquire));
    assert!(rejected.load(Ordering::Acquire));
    unchanged().await?;
    let (status, replayed, raw) = transport::submit(app, AUDIT).await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    drop(raw);
    assert!(!replayed);
    let mut tx = role_tx(pool, c, ROLE, false).await?;
    let id=sqlx::query_scalar("SELECT id FROM cmd_receipt WHERE idempotency_key='metadata-contract-approve-41' AND status='COMPLETED' AND status_code=200").fetch_one(tx.conn()).await?;
    tx.commit().await?;
    Ok(id)
}

async fn contend(app: &axum::Router) -> Check<(u64, u64, u64)> {
    let mut winners = Vec::new();
    let mut losers = Vec::new();
    let mut warnings = 0;
    for start in [1, 21] {
        let barrier = tokio::sync::Barrier::new(20);
        let run = async |n| {
            barrier.wait().await;
            post(app, n, 200, "", false).await
        };
        let results = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            futures_util::future::join_all((start..start + 20).map(run)),
        )
        .await?;
        for (n, result) in (start..).zip(results) {
            let response = result?;
            let data = &response["data"];
            match (start, data["status"].as_str()) {
                (1, Some("APPROVED_IN_CALENDAR")) => winners.push(n),
                (1, Some("ESCALATED_CFO")) => losers.push(n),
                (21, Some("APPROVED_IN_CALENDAR")) => {
                    warnings += usize::from(data["overBudget"] == true)
                }
                _ => return Err(format!("unexpected approval {response}").into()),
            }
            if start == 1 {
                assert_eq!(data["overBudget"], false);
            }
        }
    }
    assert_eq!((winners.len(), losers.len(), warnings), (10, 10, 10));
    Ok((winners[0], winners[1], losers[0]))
}

// Opposite input orders must acquire the same two budget locks in stable ID order.
async fn batches(bus: &crate::pg_session::SessionBus, c: &TenantCtx, winner: u64) -> Check {
    let gate = tokio::sync::Barrier::new(2);
    let run = async |a, b| {
        gate.wait().await;
        let receipt = AUTHORIZATION
            .scope(auth(90), send(bus, c, batch(a, b)))
            .await?;
        assert_eq!(
            receipt.data["orders"],
            json!([
            {"orgId":c.org_id,"requestId":pay(a),"amount":money(100)},
            {"orgId":c.org_id,"requestId":pay(b),"amount":money(100)}])
        );
        Ok::<_, ProblemDetails>(())
    };
    tokio::try_join!(run(winner, 21), run(21, winner))?;
    Ok(())
}
async fn allocate(
    pool: &PgPool,
    c: &TenantCtx,
    bus: &crate::pg_session::SessionBus,
    winner: u64,
    other: u64,
) -> Check<String> {
    fixture(
        pool,
        c,
        debit(&c.org_id, winner, 40) + &debit(&c.org_id, winner, 25),
    )
    .await?;
    denied(
        send(bus, c, settle(winner, 125, "pending")).await,
        422,
        INVALID,
    )?;
    let barrier = tokio::sync::Barrier::new(2);
    let race = async |key: &str| {
        barrier.wait().await;
        send(bus, c, settle(winner, 140, key)).await
    };
    let (a, b) = tokio::join!(race("forty"), race("again"));
    let first = a?;
    for receipt in [&first, &b?] {
        assert_eq!(receipt.data["paid"], money(40));
        assert_eq!(receipt.data["status"], "PARTIALLY_PAID");
        assert!(!receipt.idempotency_replayed);
    }
    denied(
        send(bus, c, settle(other, 140, "wrong")).await,
        422,
        INVALID,
    )?;
    counts(pool, c, effects(winner, 40)?).await?;
    fixture(pool, c, debit(&c.org_id, winner, 60)).await?;
    let final_payment = send(bus, c, settle(winner, 160, "sixty")).await?;
    assert_eq!(final_payment.data["paid"], money(100));
    assert_eq!(final_payment.data["status"], "PAID");
    Ok(first.cmd_receipt_id.to_string())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_contention_isolation_and_cold_replay() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("treasury-commitments", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = TenantCtx {
        active_role_id: "cfo".into(),
        ..ctx()
    };
    let accountant = TenantCtx {
        active_role_id: "chief_accountant".into(),
        ..c.to_owned()
    };
    let sibling = TenantCtx {
        active_role_id: "cfo".into(),
        tenant_id: c.tenant_id.to_owned(),
        ..ctx()
    };
    let foreign = TenantCtx {
        active_role_id: "cfo".into(),
        ..ctx()
    };
    let wrong = TenantCtx {
        tenant_id: foreign.tenant_id.to_owned(),
        ..c.to_owned()
    };
    let contexts = [&c, &sibling, &foreign];
    let admin = initialize(pg, &contexts).await?;
    let (sql, install) = seed(&c.org_id, true)?;
    let mut tx = role_tx(&admin, &c, "postgres", true).await?;
    sqlx::query(CURRENCY).execute(tx.conn()).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    let (mut pool, base, mut q) = open(pg, &contexts).await?;
    let mut bus = pg_session::SessionBus::new(base, placement(&pool, &contexts))?;
    let installer = TenantCtx {
        active_role_id: "org_admin".into(),
        ..c.to_owned()
    };
    // The contention case has forty-two independent finance principals.
    let license = aifina_testkit::license::signed_license_for_slots(
        &aifina_testkit::license::test_signing_key(),
        c.tenant_id.as_str(),
        1,
        "2029-12-31T23:59:59Z",
        &["app:accounting"],
        50,
    )?;
    command(
        &bus,
        &installer,
        Call::new(
            "lic.envelope.override",
            "finance-license",
            serde_json::from_str(&license)?,
        ),
    )
    .await?;
    let approvals = transport::seats(&pool, &c).await?;
    command(&bus, &installer, install).await?;
    let root = tempfile::tempdir()?;
    let dir = root.path();
    evidence(dir, &c.org_id, true)?;
    let (mut web, mut app) = transport::host(pg, &c, &approvals).await?;
    for call in limits() {
        command(&bus, &c, call).await?;
    }
    let create_one = async |n| {
        let mut a = auth(0);
        if n == AUDIT {
            a.principal = c.actor_id.to_owned();
        }
        AUTHORIZATION
            .scope(
                a,
                PREFLIGHT_DIR.scope(dir.to_owned(), send(&bus, &c, create(n))),
            )
            .await
    };
    create_one(AUDIT).await?;
    let lost = PREFLIGHT_DIR
        .scope(dir.to_owned(), rollback(&admin, &pool, &c, &app))
        .await?;
    evidence(dir, &c.org_id, false)?;
    assert_eq!(create_one(HELD).await?.data["status"], "BEC_HOLD");
    PREFLIGHT_DIR
        .scope(dir.to_owned(), post(&app, HELD, 409, BEC, false))
        .await?;
    evidence(dir, &c.org_id, true)?;
    for n in 1..=40 {
        assert_eq!(create_one(n).await?.data["status"], "DRAFT");
    }
    let (winner, other, loser) = PREFLIGHT_DIR.scope(dir.to_owned(), contend(&app)).await?;
    PREFLIGHT_DIR
        .scope(dir.to_owned(), batches(&bus, &accountant, winner))
        .await?;
    fixture(&pool, &c, contract(&c.org_id)).await?;
    counts(&pool, &c, effects(winner, 0)?).await?;
    let first = allocate(&pool, &accountant, &bus, winner, other).await?;
    for pass in 0..=2 {
        if pass > 0 {
            drop((bus, q, app));
            pool.close().await;
            web.close().await;
            aifina_store_pg::adapters::tax::migrate(&admin).await?;
            let base;
            (pool, base, q) = open(pg, &contexts).await?;
            bus = pg_session::SessionBus::new(base, placement(&pool, &contexts))?;
            (web, app) = transport::host(pg, &c, &approvals).await?;
        }
        let replay = send(&bus, &accountant, settle(winner, 140, "forty")).await?;
        assert!(replay.idempotency_replayed);
        assert_eq!(replay.cmd_receipt_id.as_str(), first);
        assert_eq!(replay.data["paid"], money(40));
        let reload = send(
            &bus,
            &accountant,
            settle(winner, 140, &format!("reload-{pass}")),
        )
        .await?;
        assert_eq!(reload.data["paid"], money(100));
        assert_eq!(reload.data["status"], "PAID");
        for (n, status) in [
            (winner, "APPROVED_IN_CALENDAR"),
            (loser, "ESCALATED_CFO"),
            (21, "APPROVED_IN_CALENDAR"),
            (AUDIT, "APPROVED_IN_CALENDAR"),
        ] {
            let r = post(&app, n, 200, "", true).await?;
            assert_eq!(r["data"]["status"], status);
            if n == AUDIT {
                assert_eq!(r["meta"]["cmdReceiptId"], lost);
            }
        }
        post(&app, HELD, 409, BEC, true).await?;
        installation::installed(&pool, &c).await?;
        installation::isolation(&pool, &c, &[&sibling, &foreign]).await?;
        transport::readers(&pool, &c, &q, &app).await?;
        for peer in [&sibling, &foreign] {
            denied(transport::binding(&q, peer, winner).await, 403, DENIED)?;
            for key in [CALENDAR, LIMITS] {
                assert_eq!(query(&q, peer, key, json!({})).await?, json!([]));
            }
        }
        denied(
            transport::binding(&q, &wrong, winner).await,
            403,
            "axioma.authz.access_denied",
        )?;
        denied(
            send(&bus, &wrong, limits()[0].to_owned()).await,
            403,
            "SEAT_LEASE_INVALID",
        )?;
        counts(&pool, &c, effects(winner, 100)?).await?;
    }
    drop((bus, q, app));
    pool.close().await;
    web.close().await;
    installation::histories(pg, &admin, &c).await?;
    admin.close().await;
    Ok(())
}
