//! Reopen real journal, receipt and custody records through the PG application login.
use super::{placed::export, *};
use aifina_core::{CommandReceiptId, OrgId};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, TenantPrologueCtx, TenantTx,
    adapters::journal, begin_read_tx, begin_write_tx, metadata_database as database,
};
use aifina_testkit::{
    journal_compaction_scenario::{
        COUNTS, DELTAS, DIRECT, Fact, HISTORY, LEGACY, OWNER, post as posting, recovered,
    },
    journal_fixture::cash_and_receivable_accounts,
    report_delivery_scenario::{card, denied, verify},
};
use sqlx::AssertSqlSafe;
use std::{process::Command, time::Duration};

#[path = "../support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "../journal_compaction_pg/history.rs"]
mod history;

pub(super) const CHILD: &str = "AIFINA_REPORT_PG_CHILD";
const NOW: i64 = 1_800_000_000;
const SERIAL: &str = "report-delivery-serial";
const RETRY: &str = "report-delivery-retry";
const INTERRUPT: &str = "report-delivery-interrupt";

fn prologue(c: &TenantCtx) -> Check<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}

async fn counts(tx: &mut TenantTx<'_>, org: &str) -> Check<(i64, i64, i64, i64)> {
    Ok(sqlx::query_as(COUNTS)
        .bind(org)
        .fetch_one(tx.conn())
        .await?)
}

fn host(pool: &PgPool, c: &TenantCtx, pages: &Arc<Pages>, now: i64) -> Check<ApiState> {
    let router = placement(pool, &[c]);
    let admission = Arc::new(PerOrgTokenBucket::new());
    let mut state = ApiState::with_pg_components(
        ApiConfig::default(),
        router.clone(),
        admission.clone(),
        Arc::new(PgCommandBus::new_pre_admitted(router.clone(), admission)),
        Arc::new(PgSemanticQuery::new(router)),
        Default::default(),
    );
    state.default_org_id = c.org_id.clone();
    state.default_tenant_id = c.tenant_id.clone();
    authorize(&state, c.actor_id.clone(), c.session_id.clone())?;
    state.set_clock_override_epoch_secs(Some(now));
    state.custody = Arc::new(custody::Counted(state.custody, pages.clone()));
    Ok(state)
}

async fn accepted(r: Response, replay: bool) -> Check<Response> {
    if r.status() != 200 {
        let status = r.status();
        let data = r.into_body().collect().await?.to_bytes();
        return Err(format!("{status} {}", String::from_utf8_lossy(&data)).into());
    }
    assert_eq!(r.headers()["x-idempotency-replayed"], replay.to_string());
    assert_eq!(r.headers()["x-pinned-watermark"], "2");
    Ok(r)
}

// Suspend after the first authorized read, leaving the durable TX1 lease outstanding.
struct Paused(Arc<dyn SemanticQuery>, Arc<Pages>);
impl SemanticQuery for Paused {
    fn execute<'a>(
        &'a self,
        c: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            let first = q.cursor.is_none();
            let page = self.0.execute(c, q).await?;
            if first {
                self.1.entered.notify_one();
                self.1.resume.notified().await;
            }
            Ok(page)
        })
    }
}

pub(super) async fn interrupt(input: std::ffi::OsString) -> Check {
    let (dsn, c, token): (String, TenantCtx, QueryRequest) =
        serde_json::from_slice(&std::fs::read(input)?)?;
    let pool = PgPool::connect(&dsn).await?;
    let pages = Arc::new(Pages::default());
    let state = host(&pool, &c, &pages, NOW)?;
    denied(state.semantic_query.as_ref(), &c, token).await?;
    let app = build_router(Arc::new(state));
    let lost = accepted(export(app.clone(), SERIAL, None).await?, false).await?;
    let mut pending = std::pin::pin!(export(app.clone(), INTERRUPT, None));
    tokio::select! {
        r = &mut pending => return Err(format!("expected suspension after put: {:?}", r?.status()).into()),
        r = tokio::time::timeout(Duration::from_secs(10), pages.retained.notified()) => r?,
    }
    let mut state = host(&pool, &c, &pages, NOW)?;
    state.semantic_query = Arc::new(Paused(state.semantic_query, pages.clone()));
    let mut precommit = std::pin::pin!(export(build_router(Arc::new(state)), RETRY, None));
    tokio::select! {
        r = &mut precommit => return Err(format!("expected active lease: {:?}", r?.status()).into()),
        r = tokio::time::timeout(Duration::from_secs(10), pages.entered.notified()) => r?,
    }
    problem(
        export(app, RETRY, None).await?,
        409,
        "aifina.idempotency.command_in_progress",
    )
    .await?;
    assert_eq!(pages.puts.load(Ordering::SeqCst), 2);
    assert!(lost.headers().contains_key("x-wal-lsn"));
    // Terminate only this worker. No futures, HTTP bodies or pools get a graceful drop.
    std::process::exit(73)
}

async fn isolation(pool: &PgPool, c: &TenantCtx, peers: &[TenantCtx]) -> Check {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let runtime: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER')
        AND NOT rolbypassrls AND NOT rolsuper AND current_setting('server_version_num')::int/10000=19
        FROM pg_roles WHERE rolname=current_user",
    ).fetch_one(tx.conn()).await?;
    assert!(runtime);
    for table in [
        "cmd_receipt",
        "custody_blob",
        "fin_journal_sequence",
        "fin_journal_entry",
        "fin_journal_line",
        "fin_journal_corr_pair",
        "rpt_bucket_delta",
        "rpt_turnover_bucket",
    ] {
        let paired: bool = sqlx::query_scalar(
            "SELECT c.relrowsecurity AND c.relforcerowsecurity AND
             count(*) FILTER(WHERE p.polname='axg_tenant' AND NOT p.polpermissive)=1 AND
             count(*) FILTER(WHERE p.polname='axg_scope_select' AND p.polpermissive)=1
             FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1)
             AND p.polroles=ARRAY['axioma_app'::regrole::oid] GROUP BY c.oid",
        )
        .bind(table)
        .fetch_one(tx.conn())
        .await?;
        assert!(paired, "{table}");
    }
    assert_eq!(counts(&mut tx, OWNER).await?, (2, 8, 8, 0));
    tx.commit().await?;
    for peer in peers {
        let app = build_router(Arc::new(host(pool, peer, &Arc::default(), NOW)?));
        let r = export(app, SERIAL, None).await?;
        assert_eq!(r.status(), 200);
        assert_eq!(r.headers()["x-pinned-watermark"], "1");
        let mut tx = begin_write_tx(pool, &prologue(peer)?).await?;
        assert_eq!(counts(&mut tx, peer.org_id.as_str()).await?, (1, 4, 4, 0));
        assert_eq!(counts(&mut tx, OWNER).await?, (0, 0, 0, 0));
        for (org, expected) in [(peer.org_id.as_str(), (1, 1)), (OWNER, (0, 0))] {
            let seen: (i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2),
                 (SELECT count(*) FROM custody_blob WHERE org_id=$1)",
            )
            .bind(org)
            .bind(SERIAL)
            .fetch_one(tx.conn())
            .await?;
            assert_eq!(seen, expected);
        }
        let updated = sqlx::query("UPDATE cmd_receipt SET result_json=NULL WHERE org_id=$1")
            .bind(OWNER)
            .execute(tx.conn())
            .await?;
        assert_eq!(updated.rows_affected(), 0);
        let err = sqlx::query(
            "INSERT INTO custody_blob(org_id,blob_ref,sha256_hex,content_type,size_bytes,payload_bytes)
             SELECT $1,blob_ref,sha256_hex,content_type,size_bytes,payload_bytes FROM custody_blob WHERE org_id=$2"
        ).bind(OWNER).bind(peer.org_id.as_str()).execute(tx.conn()).await.err().ok_or("foreign custody write")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501"),
            "{err}"
        );
        tx.rollback().await?;
    }
    Ok(())
}

async fn completed(pool: &PgPool, c: &TenantCtx, key: &str) -> Check<(String, String, Vec<u8>)> {
    use sha2::Digest;
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let (id, raw, bytes): (String, String, Vec<u8>) = sqlx::query_as(
        "SELECT r.id,r.result_json,b.payload_bytes FROM cmd_receipt r JOIN custody_blob b
         ON b.org_id=r.org_id AND b.sha256_hex=r.result_json::jsonb->>'sha256'
         WHERE r.org_id=$1 AND r.idempotency_key=$2 AND r.status='COMPLETED' AND r.status_code=200",
    )
    .bind(c.org_id.as_str())
    .bind(key)
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    CommandReceiptId::parse(&id)?;
    let v: Value = serde_json::from_str(&raw)?;
    assert_eq!(canonicalize_jcs_bytes(&v)?, raw.as_bytes());
    assert_eq!(v["kind"], "streaming_artifact");
    assert_eq!(v["pinnedWatermark"], "2");
    assert_eq!(v["contentLength"], bytes.len());
    assert_eq!(v["sha256"], hex::encode(sha2::Sha256::digest(&bytes)));
    Ok((id, raw, bytes))
}

async fn recover(
    pool: &PgPool,
    c: &TenantCtx,
    bus: &crate::pg_session::SessionBus,
    q: &PgSemanticQuery,
) -> Check {
    let serial = completed(pool, c, SERIAL).await?;
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let (id, stale): (String, String) = sqlx::query_as(
        "SELECT id,lease_token FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2
         AND status='IN_PROGRESS' AND result_json IS NULL AND lease_until_epoch_secs=$3",
    )
    .bind(OWNER)
    .bind(RETRY)
    .bind(NOW + 30)
    .fetch_one(tx.conn())
    .await?;
    let interrupted: String = sqlx::query_scalar(
        "SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2
         AND status='COMMITTING' AND result_json IS NULL",
    )
    .bind(OWNER)
    .bind(INTERRUPT)
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    let pages = Arc::new(Pages::default());
    let app = build_router(Arc::new(host(pool, c, &pages, NOW + 31)?));
    problem(
        export(app.clone(), INTERRUPT, None).await?,
        409,
        "aifina.idempotency.command_in_progress",
    )
    .await?;
    assert_eq!(pages.puts.load(Ordering::SeqCst), 0);
    let mut takeover = host(pool, c, &pages, NOW + 31)?;
    takeover.semantic_query = Arc::new(Paused(takeover.semantic_query, pages.clone()));
    let mut attempt = std::pin::pin!(export(build_router(Arc::new(takeover)), RETRY, None));
    tokio::select! {
        r = &mut attempt => return Err(format!("expected takeover: {:?}", r?.status()).into()),
        r = tokio::time::timeout(Duration::from_secs(10), pages.entered.notified()) => r?,
    }
    // Both tokens refer to the same IN_PROGRESS receipt. Only the replacement can enter TX2.
    let router = placement(pool, &[c]);
    let err = router
        .begin_commit_idempotency_tx2(c, &PerOrgTokenBucket::new(), false, RETRY, &stale)
        .await
        .err()
        .ok_or("stale worker entered TX2")?;
    assert_eq!(err.to_problem_details().status, 409, "{err}");
    pages.resume.notify_one();
    let winner = accepted(attempt.await?, false).await?;
    let recovered = completed(pool, c, RETRY).await?;
    assert_eq!(recovered.0, id);
    assert_ne!(serial.0, id);
    assert_ne!(interrupted, id);
    assert_eq!(winner.into_body().collect().await?.to_bytes(), recovered.2);
    assert_eq!(
        placed::workbook(&serial.2)?,
        placed::workbook(&recovered.2)?
    );
    assert!(!command(bus, c, posting(4)).await?.1);
    assert_eq!(q.execute(c, card()).await?.data["pinnedWatermark"], "3");
    for (key, saved) in [(SERIAL, serial), (RETRY, recovered)] {
        let replay = accepted(export(app.clone(), key, None).await?, true).await?;
        assert_eq!(replay.into_body().collect().await?.to_bytes(), saved.2);
        let mut joined = Vec::new();
        for range in ["bytes=0-63", "bytes=64-"] {
            let part = export(app.clone(), key, Some(range)).await?;
            assert_eq!(part.status(), 206);
            assert_eq!(part.headers()["x-idempotency-replayed"], "true");
            joined.extend_from_slice(&part.into_body().collect().await?.to_bytes());
        }
        assert_eq!(joined, saved.2);
        assert_eq!(completed(pool, c, key).await?, saved);
    }
    assert_eq!(pages.puts.load(Ordering::SeqCst), 1);
    Ok(())
}

async fn second(
    bus: &crate::pg_session::SessionBus,
    c: &TenantCtx,
) -> Check<(String, CommandReceiptId, bool)> {
    let call = posting(2);
    let r = bus
        .dispatch(
            c,
            CommandEnvelope {
                command_key: call.key.into(),
                idempotency_key: call.idempotency,
                payload: call.body,
            },
        )
        .await?;
    Ok((
        r.data["entryId"].as_str().ok_or("entry")?.into(),
        r.cmd_receipt_id,
        r.idempotency_replayed,
    ))
}

pub(super) async fn verify_delivery(pg: &TestPg19) -> Check {
    let c = TenantCtx {
        org_id: OrgId::parse(OWNER)?,
        read_sensitive: false,
        ..ctx()
    };
    let peers = [
        TenantCtx {
            tenant_id: c.tenant_id.clone(),
            ..ctx()
        },
        ctx(),
    ];
    let all = [&c, &peers[0], &peers[1]];
    let admin = initialize(pg, &all).await?;
    history::upgrade(pg, &admin).await?;
    eprintln!(
        "PG19 populated upgrade matched clean FKs and sequence 37 twice, fence SQLSTATE 55000"
    );
    for org in all {
        let mut tx = begin_write_tx(&admin, &prologue(org)?).await?;
        sqlx::raw_sql(AssertSqlSafe(cash_and_receivable_accounts(
            org.org_id.as_str(),
            "USD",
        )))
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    admin.close().await;
    let (pool, bus, q) = open(pg, &all).await?;
    let bus = crate::pg_session::SessionBus::new(bus, placement(&pool, &all))?;
    for peer in &peers {
        assert!(!command(&bus, peer, posting(3)).await?.1);
    }
    assert!(!command(&bus, &c, posting(1)).await?.1);
    let mut tx = begin_write_tx(&pool, &prologue(&c)?).await?;
    let call = posting(2);
    journal::dispatch(
        tx.conn(),
        &c,
        call.key,
        &call.body,
        &call.idempotency,
        1_780_000_000_000,
    )
    .await?
    .ok_or("second post")?;
    assert_eq!(counts(&mut tx, OWNER).await?, (2, 8, 8, 0));
    assert_eq!(q.execute(&c, card()).await?.data["pinnedWatermark"], "1");
    drop(tx);
    drop((bus, q));
    pool.close().await;

    let (pool, bus, q) = open(pg, &all).await?;
    let bus = crate::pg_session::SessionBus::new(bus, placement(&pool, &all))?;
    assert_eq!(q.execute(&c, card()).await?.data["pinnedWatermark"], "1");
    let barrier = tokio::sync::Barrier::new(2);
    let send = async || {
        barrier.wait().await;
        second(&bus, &c).await
    };
    let (a, b) = tokio::try_join!(send(), send())?;
    assert_ne!(a.2, b.2);
    assert_eq!(a.1, b.1);
    assert_eq!(a.0, b.0);
    let token = verify(&q, &c, &peers).await?;
    drop((bus, q));
    pool.close().await;

    let input = tempfile::NamedTempFile::new()?;
    let dsn = pg.dsn(DB, "aifina_runtime", "metadata_runtime");
    std::fs::write(input.path(), canonicalize_jcs_bytes(&(dsn, &c, token))?)?;
    let child = Command::new(std::env::current_exe()?)
        .args(["--exact", "durable_report_delivery", "--nocapture"])
        .env(CHILD, input.path())
        .status()?;
    assert_eq!(child.code(), Some(73));

    let (pool, bus, q) = open(pg, &all).await?;
    let bus = crate::pg_session::SessionBus::new(bus, placement(&pool, &all))?;
    assert_eq!(second(&bus, &c).await?, (a.0.clone(), a.1, true));
    let entry = query(&q, &c, "fin.journal_entry", json!({"entryId":a.0})).await?;
    assert_eq!(entry["identities"][0]["id"], a.0);
    verify(&q, &c, &peers).await?;
    isolation(&pool, &c, &peers).await?;
    eprintln!("PG19 paired FORCE RLS verified for both peers, foreign writes SQLSTATE 42501");
    recover(&pool, &c, &bus, &q).await?;
    eprintln!("PG19 serial and recovered worksheets match, replay pin 2 at live pin 3");
    pool.close().await;
    Ok(())
}
