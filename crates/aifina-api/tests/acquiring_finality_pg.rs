//! Final settlement under the application role, including cold receipt replay.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "../../aifina-store-pg/tests/acquiring_storage/catalog.rs"]
mod catalog;
#[path = "acquiring_finality_pg/installation.rs"]
mod installation;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "support/role_tx.rs"]
mod role_tx;
#[path = "support/acquiring_finality.rs"]
mod scenario;
#[path = "../../aifina-store-pg/tests/acquiring_storage/seed.rs"]
mod seed;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};
use aifina_store_pg::{PgPool, metadata_database as database};
use aifina_store_sqlite::engines::bank::acquiring::{RECONCILE, VIEW};
use aifina_testkit::{TestPg19, document_scenario::Call, vat_scenario::fixtures};
use journal_host::*;
use licensed_bus::*;
use role_tx::role_tx;
use scenario::*;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DB: &str = "acquiring_finality";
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
fn denied<T>(result: Result<T, ProblemDetails>, status: u16, code: &str) -> Test {
    let e = result.err().ok_or("unexpected success")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(())
}

async fn rejected_uploads(
    pg: &TestPg19,
    c: &TenantCtx,
    bus: &crate::pg_session::SessionBus,
) -> Test {
    use authenticated_http::*;
    let (pool, app) = open_http_host(
        pg,
        DB,
        c,
        placement,
        licensed_bus,
        &[("writer", "chief_accountant")],
        |_| {},
    )
    .await?;
    let path = "/api/v1/bank/acquiring/reconcile";
    for call in malformed()? {
        let large = call.idempotency.ends_with("unpacked");
        let (status, replay, raw) =
            http_post_as(&app, "writer", path, &call.idempotency, &call.body).await?;
        let problem: Value = serde_json::from_slice(&raw)?;
        let (expected, code) = if large {
            (413, "aifina.http.payload_too_large")
        } else {
            (422, INVALID)
        };
        assert_eq!(status.as_u16(), expected, "{} {problem}", call.idempotency);
        assert!(!replay);
        assert_eq!(problem["code"], code);
        assert_eq!(problem["status"], expected);
        assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&problem)?);
        if large {
            denied(send(bus, c, call).await, 422, INVALID)?;
        }
    }
    let mut tx = role_tx(&pool, c, "axioma_app", false).await?;
    let n:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM bnk_acquiring_batch)+(SELECT count(*) FROM bnk_acquiring_receipt)+(SELECT count(*) FROM bnk_acquiring_slip)+(SELECT count(*) FROM bnk_statement_tx WHERE journal_entry_id IS NOT NULL)").fetch_one(tx.conn()).await?;
    assert_eq!(n, 0);
    tx.commit().await?;
    drop(app);
    pool.close().await;
    Ok(())
}

async fn persisted(pool: &PgPool, c: &TenantCtx, done: bool) -> Test {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    for (sql, n) in effects(&c.org_id, done) {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql.as_str()))
                .fetch_one(tx.conn())
                .await?,
            n,
            "{sql}"
        );
    }
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM cmd_receipt WHERE command_type=$1 AND status='COMPLETED' AND status_code BETWEEN 200 AND 299").bind(RECONCILE).fetch_one(tx.conn()).await?;
    assert_eq!(n, if done { 4 } else { 1 });
    tx.commit().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allocation_rollback_race_and_lost_response() -> Test {
    let pg = PG
        .get_or_init(|| TestPg19::start("acquiring-finality", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let sibling = TenantCtx {
        tenant_id: c.tenant_id.to_owned(),
        ..ctx()
    };
    let foreign = ctx();
    let wrong = TenantCtx {
        tenant_id: foreign.tenant_id.to_owned(),
        ..c.to_owned()
    };
    let contexts = [&c, &sibling, &foreign];
    let admin = initialize(pg, &contexts).await?;
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let mut tx = role_tx(&admin, &c, "postgres", true).await?;
    sqlx::query(seed::RUBLE).execute(tx.conn()).await?;
    sqlx::raw_sql(AssertSqlSafe(
        fixtures::seed_ru_vat_sql(&c.org_id, &release, true)? + &seed::seed(&c.org_id)?,
    ))
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    installation::installed(&admin, &c, None).await?;
    sqlx::raw_sql("CREATE FUNCTION fail_allocated_fee() RETURNS trigger LANGUAGE plpgsql AS $$
      BEGIN IF (SELECT count(*) FROM bnk_acquiring_slip s JOIN bnk_acquiring_receipt r ON r.org_id=s.org_id AND r.id=s.receipt_id AND r.batch_id=s.batch_id WHERE s.org_id=NEW.org_id)=2
        THEN RAISE EXCEPTION 'allocated fee'; END IF; RETURN NEW; END $$;
      CREATE TRIGGER reject_fee BEFORE INSERT ON fin_entry_seal FOR EACH ROW EXECUTE FUNCTION fail_allocated_fee();").execute(&admin).await?;
    let (pool, base, q) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(base, placement(&pool, &contexts))?;
    let installer = TenantCtx {
        active_role_id: "org_admin".into(),
        ..c.to_owned()
    };
    activate_license(&bus, &installer, 1).await?;
    command(
        &bus,
        &installer,
        Call::new("tax.install_pack", "install", release.request),
    )
    .await?;
    rejected_uploads(pg, &c, &bus).await?;
    let (id, replay) = command(&bus, &c, provisional()).await?;
    assert!(!replay);
    let read = query(&q, &c, VIEW, json!({"batchId":id})).await?;
    expect_view(&read, &id, PROVISIONAL)?;
    denied(send(&bus, &c, finalize("race-a")).await, 500, FAILURE)?;
    persisted(&pool, &c, false).await?;
    sqlx::raw_sql("DROP TRIGGER reject_fee ON fin_entry_seal; DROP FUNCTION fail_allocated_fee();")
        .execute(&admin)
        .await?;
    let (hold, _) = command(&bus, &c, ambiguous()).await?;
    let barrier = tokio::sync::Barrier::new(2);
    let race = async |tag: &str| {
        barrier.wait().await;
        send(&bus, &c, finalize(tag)).await
    };
    let (a, b) = tokio::join!(race("race-a"), race("race-b"));
    let first = a?;
    drop(b?);
    assert!(!first.idempotency_replayed);
    expect_view(&first.data, &id, FINAL)?;
    assert_eq!(first.data["journalEntryId"], read["journalEntryId"]);
    denied(send(&bus, &c, changed("changed")).await, 422, REJECTED)?;
    denied(
        send(&bus, &c, changed("race-a")).await,
        422,
        "axioma.idempotency.fingerprint_mismatch",
    )?;
    persisted(&pool, &c, true).await?;
    let mut tx = role_tx(&pool, &c, "axioma_app", false).await?;
    let lost:String=sqlx::query_scalar("SELECT id FROM cmd_receipt WHERE idempotency_key='metadata-contract-race-b' AND status='COMPLETED'").fetch_one(tx.conn()).await?;
    tx.commit().await?;
    assert_ne!(first.cmd_receipt_id.as_str(), lost);
    drop((bus, q));
    pool.close().await;
    for _ in 0..2 {
        aifina_store_pg::adapters::tax::migrate(&admin).await?;
        let (pool, base, q) = open(pg, &contexts).await?;
        let bus = pg_session::SessionBus::new(base, placement(&pool, &contexts))?;
        for (tag, receipt) in [
            ("race-b", lost.as_str()),
            ("race-a", first.cmd_receipt_id.as_str()),
        ] {
            let replay = send(&bus, &c, finalize(tag)).await?;
            assert!(replay.idempotency_replayed);
            assert_eq!(replay.cmd_receipt_id.as_str(), receipt);
            expect_view(&replay.data, &id, FINAL)?;
        }
        for (batch, status) in [(&id, FINAL), (&hold, HOLD)] {
            expect_view(
                &query(&q, &c, VIEW, json!({"batchId":batch})).await?,
                batch,
                status,
            )?;
        }
        for (actor, status, code) in [
            (&sibling, 404, "aifina.resource.not_found"),
            (&foreign, 404, "aifina.resource.not_found"),
            (&wrong, 403, "axioma.authz.access_denied"),
        ] {
            denied(
                q.execute(
                    actor,
                    QueryRequest {
                        view_key: VIEW.into(),
                        filters: json!({"batchId":id}),
                        cursor: None,
                        limit: 1,
                    },
                )
                .await,
                status,
                code,
            )?;
        }
        for call in [finalize("race-a"), finalize("wrong")] {
            denied(send(&bus, &wrong, call).await, 403, "SEAT_LEASE_INVALID")?;
        }
        installation::isolation(&pool, &c, &[&sibling, &foreign]).await?;
        persisted(&pool, &c, true).await?;
        drop((bus, q));
        pool.close().await;
    }
    installation::histories(pg, &admin, &c).await?;
    admin.close().await;
    Ok(())
}
