//! Runtime PG19, authenticated reports, recovery and signed membership.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{CommandReceiptId, OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx, adapters::journal, begin_read_tx, begin_write_tx,
    metadata_database as database,
};
use aifina_testkit::{
    TestPg19,
    document_scenario::Call,
    journal_compaction_scenario::{
        COUNTS, Check, DELTAS, DIRECT, Fact, HISTORY, Issued, LEGACY, OWNER, recovered, replay,
    },
    report_delivery_scenario::denied,
    report_drilldown_scenario::*,
};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
#[expect(dead_code, reason = "Use full command receipts and signed pages")]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "report_drilldown_pg/authorization.rs"]
mod authorization;
#[path = "journal_compaction_pg/history.rs"]
mod history;
#[path = "support/authenticated_http.rs"]
mod http;
const DB: &str = "report_drilldown";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
fn prologue(c: &TenantCtx) -> Check<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
async fn counts(tx: &mut TenantTx<'_>, org: &str) -> Check<(i64, i64, i64, i64)> {
    Ok(sqlx::query_as(COUNTS)
        .bind(org)
        .fetch_one(tx.conn())
        .await?)
}
async fn send(bus: &dyn CommandBus, c: &TenantCtx, call: Call) -> Check<Issued> {
    let r = bus
        .dispatch(
            &TenantCtx {
                correlation_id: CommandReceiptId::generate(),
                ..c.clone()
            },
            CommandEnvelope {
                command_key: call.key.into(),
                idempotency_key: call.idempotency,
                payload: call.body,
            },
        )
        .await?;
    Ok((
        r.data["entryId"].as_str().ok_or("entry")?.into(),
        r.cmd_receipt_id.to_string(),
        r.idempotency_replayed,
    ))
}
async fn isolation(pool: &PgPool, c: &TenantCtx, peers: &[TenantCtx]) -> Check {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let runtime:bool=sqlx::query_scalar("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER')
        AND NOT rolbypassrls AND NOT rolsuper AND current_setting('server_version_num')::int/10000=19
        FROM pg_roles WHERE rolname=current_user").fetch_one(tx.conn()).await?;
    assert!(runtime);
    for table in [
        "fin_account_version",
        "fin_posting_group",
        "fin_journal_sequence",
        "fin_journal_entry",
        "fin_journal_line",
        "fin_journal_corr_pair",
        "fin_entry_seal",
        "custody_blob",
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
    let before = counts(&mut tx, OWNER).await?;
    assert_eq!(before.0, 617);
    tx.commit().await?;
    for peer in peers {
        let mut tx = begin_write_tx(pool, &prologue(peer)?).await?;
        assert_eq!(counts(&mut tx, peer.org_id.as_str()).await?, (1, 4, 4, 0));
        assert_eq!(counts(&mut tx, OWNER).await?, (0, 0, 0, 0));
        let update =
            sqlx::query("UPDATE fin_journal_sequence SET committed_seq=999 WHERE org_id=$1")
                .bind(OWNER)
                .execute(tx.conn())
                .await?;
        assert_eq!(update.rows_affected(), 0);
        let err =
            sqlx::query("INSERT INTO fin_journal_sequence(org_id,committed_seq) VALUES($1,1)")
                .bind(OWNER)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("foreign write")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501"),
            "{err}"
        );
        tx.rollback().await?;
    }
    for (scope, expected) in [("*", 7), ("", 0)] {
        let scoped = TenantCtx {
            visible_direction_ids: scope.into(),
            ..c.clone()
        };
        let mut tx = begin_read_tx(pool, &prologue(&scoped)?).await?;
        let visible: (i64, i64, i64) = sqlx::query_as(
            "SELECT count(DISTINCT e.id),count(DISTINCT l.id),count(DISTINCT p.id)
          FROM fin_journal_entry e JOIN fin_journal_line l ON (l.org_id,l.entry_id)=(e.org_id,e.id)
          JOIN fin_journal_corr_pair p ON (p.org_id,p.entry_id)=(e.org_id,e.id)
          WHERE e.org_id=$1 AND e.occurred_on='2026-04-04'",
        )
        .bind(OWNER)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(visible, (expected, 2 * expected, expected));
        if scope == "*" {
            assert_eq!(counts(&mut tx, OWNER).await?, before);
        }
        tx.commit().await?;
    }
    Ok(())
}

#[tokio::test]
async fn live_reports() -> Check {
    const CHILD: &str = "AIFINA_PG_REPORT_REOPEN";
    if let Some(file) = std::env::var_os(CHILD) {
        let (dsn, c, d): (String, TenantCtx, QueryRequest) =
            serde_json::from_slice(&std::fs::read(file)?)?;
        let pool = PgPool::connect(&dsn).await?;
        let q = aifina_store_pg::PgSemanticQuery::new(placement(&pool, &[&c]));
        denied(&q, &c, d).await?;
        let fresh = cash(&q, &c, 610).await?;
        assert_eq!(
            q.execute(&c, fresh).await?.data["rows"]
                .as_array()
                .ok_or("cash")?
                .len(),
            5
        );
        reconcile(&q, &c, 610).await?;
        pool.close().await;
        return Ok(());
    }
    let pg = PG
        .get_or_init(|| TestPg19::start("reports", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = TenantCtx {
        org_id: OrgId::parse(OWNER)?,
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
    for org in all {
        let mut tx = begin_write_tx(&admin, &prologue(org)?).await?;
        sqlx::raw_sql(AssertSqlSafe(setup(&org.org_id)?))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }
    admin.close().await;
    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    for peer in &peers {
        assert!(!send(&bus, peer, peer_post()).await?.2);
    }
    let dispatch = async |call| send(&bus, &c, call).await;
    management(&q, &c, dispatch).await?;
    populate(dispatch).await?;
    let serial = reconcile(&q, &c, 609).await?;
    let mut tx = begin_write_tx(&pool, &prologue(&c)?).await?;
    let call = collection();
    journal::dispatch(
        tx.conn(),
        &c,
        call.key,
        &call.body,
        &call.idempotency,
        1_780_000_000_000,
    )
    .await?
    .ok_or("collection")?;
    assert_eq!(counts(&mut tx, OWNER).await?.0, 610);
    pinned(&q, &c, &cash(&q, &c, 609).await?).await?;
    tx.rollback().await?;
    drop((bus, q));
    pool.close().await;
    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    let d = cash(&q, &c, 609).await?;
    permissions(&q, &c, &peers, &d).await?;
    let barrier = tokio::sync::Barrier::new(2);
    let writer = TenantCtx {
        session_id: aifina_core::SessionId::generate(),
        ..c.clone()
    };
    let (first, concurrent) = tokio::try_join!(
        async {
            barrier.wait().await;
            send(&bus, &writer, collection()).await
        },
        async {
            barrier.wait().await;
            reconcile(&q, &c, 609).await
        }
    )?;
    assert_eq!(serial, concurrent);
    pinned(&q, &c, &d).await?;
    assert_eq!(serial, reconcile(&q, &c, 609).await?);
    let input = tempfile::NamedTempFile::new()?;
    std::fs::write(
        input.path(),
        canonicalize_jcs_bytes(&(pg.dsn(DB, "aifina_runtime", "metadata_runtime"), &c, &d))?,
    )?;
    drop((bus, q));
    pool.close().await;
    assert!(
        std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "live_reports", "--nocapture"])
            .env(CHILD, input.path())
            .status()?
            .success()
    );
    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    replay(&first, send(&bus, &writer, collection()).await?);
    reconcile(&q, &c, 610).await?;
    authorization::exercise(pg, &c).await?;
    contours(&q, &c, async |call| send(&bus, &c, call).await).await?;
    isolation(&pool, &c, &peers).await?;
    capital(&q, &c, async |call| send(&bus, &c, call).await).await?;
    pool.close().await;
    Ok(())
}
