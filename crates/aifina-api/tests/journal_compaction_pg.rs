//! Check sealed journal coverage at each committed prefix using the real PG19 role.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx,
    adapters::journal::{self, analytics},
    begin_read_tx, begin_write_tx, metadata_database as database,
};
use aifina_testkit::{
    TestPg19, document_scenario::Call, journal_compaction_scenario::*,
    journal_fixture::cash_and_receivable_accounts,
};
use sqlx::AssertSqlSafe;
use std::{sync::OnceLock, time::Duration};
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "journal_compaction_pg/history.rs"]
mod history;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
const DB: &str = "journal_compaction";
static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();

fn prologue(c: &TenantCtx) -> Check<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}

async fn send(bus: &dyn CommandBus, c: &TenantCtx, call: Call) -> Check<Issued> {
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
        r.data["entryId"].as_str().ok_or("missing entry")?.into(),
        r.cmd_receipt_id.to_string(),
        r.idempotency_replayed,
    ))
}
async fn counts(tx: &mut TenantTx<'_>, org: &str) -> Check<(i64, i64, i64, i64)> {
    Ok(sqlx::query_as(COUNTS)
        .bind(org)
        .fetch_one(tx.conn())
        .await?)
}
async fn scan(pool: &PgPool, c: &TenantCtx, n: i64, covered: usize) -> Check<Scan> {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let org = c.org_id.as_str();
    assert_eq!(
        counts(&mut tx, org).await?,
        (n, 4 * n, 4 * n, i64::try_from(covered)?)
    );
    let out = reconcile(
        n,
        covered,
        sqlx::query_as(DIRECT)
            .bind(org)
            .fetch_all(tx.conn())
            .await?,
        sqlx::query_as(DELTAS)
            .bind(org)
            .fetch_all(tx.conn())
            .await?,
        sqlx::query_as(BUCKETS)
            .bind(org)
            .fetch_all(tx.conn())
            .await?,
        sqlx::query_as(PAIRS).bind(org).fetch_all(tx.conn()).await?,
    )?;
    tx.commit().await?;
    Ok(out)
}

async fn compact(pool: &PgPool, c: &TenantCtx) -> Check {
    analytics::compact(
        &placement(pool, &[c]),
        c.tenant_id.to_string(),
        c.org_id.to_string(),
        1,
    )
    .await?;
    Ok(())
}
async fn staged<'a>(pool: &'a PgPool, c: &TenantCtx) -> Check<TenantTx<'a>> {
    let mut p = prologue(c)?;
    p.actor_id = "sys:rollup".into();
    p.active_persona = "sys.worker".into();
    let mut tx = begin_write_tx(pool, &p).await?;
    sqlx::query("SELECT axioma.compact_turnover()")
        .execute(tx.conn())
        .await?;
    Ok(tx)
}

async fn isolation(
    pool: &PgPool,
    reads: &dyn aifina_ports::SemanticQuery,
    c: &TenantCtx,
    peers: &[TenantCtx],
    covered: usize,
) -> Check {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let runtime: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER')
        AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(tx.conn())
    .await?;
    assert!(runtime);
    for table in [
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
    tx.commit().await?;
    for peer in peers {
        current(reads, peer, 1).await?;
        let mut tx = begin_write_tx(pool, &prologue(peer)?).await?;
        assert_eq!(counts(&mut tx, peer.org_id.as_str()).await?, (1, 4, 4, 0));
        assert_eq!(counts(&mut tx, OWNER).await?, (0, 0, 0, 0));
        assert_eq!(
            sqlx::query("UPDATE fin_journal_sequence SET committed_seq=999 WHERE org_id=$1")
                .bind(OWNER)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            0
        );
        let err = sqlx::query("SELECT axioma.compact_turnover()")
            .execute(tx.conn())
            .await
            .err()
            .ok_or("ordinary actor published buckets")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
        current(reads, c, 300).await?;
        scan(pool, c, 300, covered).await?;
    }
    Ok(())
}

// The first writer waits in an AFTER seal trigger. Observe the actual lock chain,
// including the second writer waiting on the first transaction's sequence row.
async fn blocked(pool: &PgPool, pid: i32, sequence: bool) -> Check<i32> {
    Ok(tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some((waiter, statement)) = sqlx::query_as::<_, (i32, String)>(
                "SELECT pid,query FROM pg_stat_activity WHERE datname=current_database()
              AND usename=current_user AND $1=ANY(pg_blocking_pids(pid))",
            )
            .bind(pid)
            .fetch_optional(pool)
            .await?
            {
                if sequence {
                    assert!(
                        statement.contains("INSERT INTO fin_journal_sequence"),
                        "writer blocked before the sequence allocator on {statement}"
                    );
                }
                return Ok::<_, sqlx::Error>(waiter);
            }
            tokio::task::yield_now().await;
        }
    })
    .await??)
}

async fn race(
    pool: &PgPool,
    c: &TenantCtx,
    bus: &dyn CommandBus,
    q: &dyn aifina_ports::SemanticQuery,
    cursor: &str,
) -> Check {
    current(q, c, 99).await?;
    let mut gate = begin_write_tx(pool, &prologue(c)?).await?;
    let pid: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM pg_advisory_xact_lock(75200301)")
            .fetch_one(gate.conn())
            .await?;
    let (release, wait) = tokio::sync::oneshot::channel();
    let first = send(bus, c, post(100));
    let second = async {
        wait.await?;
        send(bus, c, post(101)).await
    };
    let observe = async {
        let writer = blocked(pool, pid, false).await?;
        release.send(()).map_err(|_| "writer gone")?;
        blocked(pool, writer, true).await?;
        let mut batch = staged(pool, c).await?;
        assert_eq!(counts(&mut batch, OWNER).await?, (99, 396, 396, 198));
        assert_eq!(counts(&mut gate, OWNER).await?, (99, 396, 396, 0));
        batch.commit().await?;
        assert_eq!(counts(&mut gate, OWNER).await?, (99, 396, 396, 198));
        gate.commit().await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let (a, b, ()) = tokio::try_join!(first, second, observe)?;
    assert!(!a.2 && !b.2);
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let order:Vec<(i64,String)>=sqlx::query_as("SELECT sequence,id FROM fin_journal_entry WHERE org_id=$1 AND sequence>=100 ORDER BY sequence").bind(OWNER).fetch_all(tx.conn()).await?;
    assert_eq!(order, [(100, a.0), (101, b.0)]);
    tx.commit().await?;
    scan(pool, c, 101, 198).await?;
    current(q, c, 101).await?;
    resume(q, c, cursor).await?;
    Ok(())
}

async fn http(pg: &TestPg19, c: &TenantCtx) -> Check {
    let (pool, app) = http_host::host(pg, c).await?;
    let mut r = request();
    for status in [200, 400] {
        let (actual, _, bytes) = http_host::post(
            &app,
            "/api/v1/analytics/query",
            &format!("turnover-{status}"),
            &serde_json::to_value(&r)?,
        )
        .await?;
        let v: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(actual.as_u16(), status, "{v}");
        assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&v)?);
        if status == 200 {
            assert_eq!(
                v["data"]["rows"][11]["turnoverDr"],
                serde_json::json!({"minor":"47193","currency":"USD"})
            );
        } else {
            assert_eq!(v["status"], 400);
            assert_eq!(v["code"], "aifina.analytics.period_scope_required");
            assert_eq!(
                v["type"],
                "urn:axioma:problem:unknown:aifina:analytics:period_scope_required"
            );
        }
        r.filters = serde_json::json!({"bookCode":"MGMT","currency":"USD"});
    }
    drop(app);
    pool.close().await;
    Ok(())
}

static SCHEMA: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn server() -> Check<&'static TestPg19> {
    Ok(INSTANCE
        .get_or_init(|| TestPg19::start("turnover", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}

#[tokio::test]
async fn serialized_horizons_and_restart() -> Check {
    let pg = server()?;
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
    let serial = ctx();
    let all = [&c, &peers[0], &peers[1], &serial];
    let admin = {
        let _init = SCHEMA.lock().await;
        initialize(pg, &all).await?
    };
    for owner in all {
        let mut tx = begin_write_tx(&admin, &prologue(owner)?).await?;
        sqlx::raw_sql(AssertSqlSafe(cash_and_receivable_accounts(
            owner.org_id.as_str(),
            "USD",
        )))
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    sqlx::raw_sql("CREATE FUNCTION hold_seal() RETURNS trigger LANGUAGE plpgsql AS $$
      BEGIN IF (SELECT sequence FROM fin_journal_entry WHERE org_id=NEW.org_id AND id=NEW.entry_id)=100 THEN
        PERFORM pg_advisory_xact_lock(75200301); END IF; RETURN NEW; END $$;
      CREATE TRIGGER wait_seal AFTER INSERT ON fin_entry_seal FOR EACH ROW EXECUTE FUNCTION hold_seal()").execute(&admin).await?;
    admin.close().await;
    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    current(&q, &c, 0).await?;
    for peer in &peers {
        assert!(!command(&bus, peer, post(1)).await?.1);
    }
    stream(1..=99, async |call| send(&bus, &c, call).await).await?;
    let cursor = pin(&q, &c).await?;
    let prefix = scan(&pool, &c, 99, 0).await?;
    let mut tx = begin_write_tx(&pool, &prologue(&c)?).await?;
    let call = post(100);
    assert!(
        journal::dispatch(
            tx.conn(),
            &c,
            call.key,
            &call.body,
            &call.idempotency,
            1_780_000_000_000
        )
        .await?
        .is_some()
    );
    assert_eq!(counts(&mut tx, OWNER).await?, (100, 400, 400, 0));
    let mut batch = staged(&pool, &c).await?;
    assert_eq!(counts(&mut batch, OWNER).await?, (99, 396, 396, 198));
    current(&q, &c, 99).await?;
    resume(&q, &c, &cursor).await?;
    batch.rollback().await?;
    tx.rollback().await?;
    drop((bus, q));
    pool.close().await;

    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    assert_eq!(prefix, scan(&pool, &c, 99, 0).await?);
    // Two concurrent writers must reach the sequence allocator. Establish
    // an already-recorded license time within tolerated clock skew so the
    // first writer does not also hold the license high-water update lock.
    let mut tx = begin_write_tx(&pool, &prologue(&c)?).await?;
    let hwm = jiff::Timestamp::now().as_second() + 30;
    sqlx::query(
        "SELECT axioma.lic_advance_clock_or_tamper(scope_key, $2, $2, FALSE, NULL, NULL)
        FROM lic_org_scope_binding WHERE org_id=$1",
    )
    .bind(c.org_id.as_str())
    .bind(hwm)
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    race(&pool, &c, &bus, &q, &cursor).await?;
    let end = stream(102..=300, async |call| send(&bus, &c, call).await).await?;
    stream(1..=300, async |call| send(&bus, &serial, call).await).await?;
    let control = current(&q, &serial, 300).await?;
    scan(&pool, &serial, 300, 0).await?;
    isolation(&pool, &q, &c, &peers, 198).await?;
    assert_eq!(control, current(&q, &c, 300).await?);
    let before = scan(&pool, &c, 300, 198).await?;
    compact(&pool, &c).await?;
    drop((bus, q));
    pool.close().await;

    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    replay(&end, send(&bus, &c, post(300)).await?);
    assert_eq!(before, scan(&pool, &c, 300, 454).await?);
    for _ in 0..2 {
        compact(&pool, &c).await?;
        assert_eq!(before, scan(&pool, &c, 300, 600).await?);
        resume(&q, &c, &cursor).await?;
        assert_eq!(control, current(&q, &c, 300).await?);
    }
    before.prefixes(&q, &c).await?;
    invalid(&q, &c).await?;
    isolation(&pool, &q, &c, &peers, 600).await?;
    let first = query(
        &q,
        &c,
        "fin.journal_entry",
        serde_json::json!({"entryId":end.0}),
    )
    .await?;
    assert_eq!(first["identities"][0]["id"], end.0);
    for peer in &peers {
        assert!(
            query(
                &q,
                peer,
                "fin.journal_entry",
                serde_json::json!({"entryId":end.0})
            )
            .await?
            .is_null()
        );
    }
    drop((bus, q));
    pool.close().await;
    http(pg, &c).await
}

#[tokio::test]
async fn fenced_predecessor_and_repeated_upgrade() -> Check {
    let pg = server()?;
    let _init = SCHEMA.lock().await;
    let root = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    sqlx::raw_sql("CREATE DATABASE journal_clean")
        .execute(&root)
        .await?;
    root.close().await;
    let admin = initialize_in(pg, &[], "journal_clean").await?;
    history::upgrade(pg, &admin).await?;
    admin.close().await;
    Ok(())
}
