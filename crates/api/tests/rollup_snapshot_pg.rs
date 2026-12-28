//! Runtime-role reads, paired policies, installed stripes and recovery on PG19.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_analytics::rollup::lambda_tail_merger::stripe_for_sequence;
use aifina_core::{OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, SemanticQuery};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
use aifina_store_pg::{
    PgPool, TenantPrologueCtx,
    adapters::journal::{self, analytics},
    begin_read_tx, begin_write_tx, metadata_database as database,
};
use aifina_testkit::{
    TestPg19, document_scenario::Call, journal_compaction_scenario::*,
    journal_fixture::cash_and_receivable_accounts, rollup_snapshot_scenario as snapshot,
};
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "support/authenticated_http.rs"]
mod http_host;
#[path = "rollup_snapshot_pg/upgrade.rs"]
mod upgrade;
const DB: &str = "rollup_snapshots";
static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();

fn prologue(c: &TenantCtx) -> Check<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
fn envelope(call: Call) -> CommandEnvelope {
    CommandEnvelope {
        command_key: call.key.into(),
        idempotency_key: call.idempotency,
        payload: call.body,
    }
}
async fn send(bus: &dyn CommandBus, c: &TenantCtx, call: Call) -> Check<Issued> {
    let r = bus.dispatch(c, envelope(call)).await?;
    let id = r.data["entryId"]
        .as_str()
        .unwrap_or(r.cmd_receipt_id.as_str());
    Ok((
        id.into(),
        r.cmd_receipt_id.to_string(),
        r.idempotency_replayed,
    ))
}
async fn scan(pool: &PgPool, c: &TenantCtx, q: &dyn SemanticQuery) -> Check {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let org = c.org_id.as_str();
    let scan = reconcile(
        50,
        98,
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
    scan.prefixes(q, c).await
}

async fn physical(pool: &PgPool, c: &TenantCtx) -> Check {
    for (reader, n, total, _) in snapshot::scopes(c) {
        let mut tx = begin_read_tx(pool, &prologue(&reader)?).await?;
        assert!(sqlx::query_scalar::<_,bool>("SELECT current_user='aifina_runtime'
           AND pg_has_role(current_user,'axioma_app','MEMBER') AND NOT rolbypassrls AND NOT rolsuper
           AND current_setting('server_version_num')::integer BETWEEN 190000 AND 199999 FROM pg_roles WHERE rolname=current_user")
           .fetch_one(tx.conn()).await?);
        for (table, mult) in snapshot::TABLES {
            let paired:bool=sqlx::query_scalar("SELECT c.relrowsecurity AND c.relforcerowsecurity AND
                count(*) FILTER(WHERE p.polname='axg_tenant' AND NOT p.polpermissive AND p.polcmd='*')=1 AND
                count(*) FILTER(WHERE p.polname='axg_scope_select' AND p.polpermissive AND p.polcmd='r')=1
                FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1)
                AND p.polroles=ARRAY['axioma_app'::regrole::oid] GROUP BY c.oid")
                .bind(table).fetch_one(tx.conn()).await?;
            assert!(paired, "{table}");
            let rows=sqlx::query_as::<_,(i64,i64,i64)>(AssertSqlSafe(format!(
                "SELECT committed_seq,stripe,count(*) FROM {table} WHERE org_id=$1 GROUP BY committed_seq,stripe ORDER BY committed_seq")))
                .bind(c.org_id.as_str()).fetch_all(tx.conn()).await?;
            let expected: Vec<_> = (1..=50)
                .chain(
                    match (reader.read_sensitive, reader.visible_direction_ids.as_str()) {
                        (false, "*") => vec![51, 52],
                        (true, "") => vec![53],
                        (false, "") => vec![],
                        _ => vec![51, 52, 53, 54],
                    },
                )
                .collect();
            assert_eq!(rows.len(), usize::try_from(n)?);
            assert_eq!(
                rows.iter().map(|r| r.0).collect::<Vec<_>>(),
                expected,
                "{table}"
            );
            for (seq, stripe, count) in &rows {
                assert_eq!(
                    (*stripe, *count),
                    (i64::from(stripe_for_sequence(u64::try_from(*seq)?)), mult)
                );
            }
            if n == 54 {
                snapshot::stripes(&rows, n, mult);
            }
            let sum: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT sum(turnover_dr)::bigint FROM {table} WHERE org_id=$1"
            )))
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?;
            assert_eq!(sum, total, "{table}");
        }
        tx.commit().await?;
    }
    Ok(())
}

async fn isolation(
    pool: &PgPool,
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    peers: &[TenantCtx],
    entry: &str,
) -> Check {
    for peer in peers {
        snapshot::isolation(q, c, peer, entry).await?;
        for (table, mult) in snapshot::TABLES {
            let mut tx = begin_write_tx(pool, &prologue(peer)?).await?;
            let counts=sqlx::query_as::<_,(i64,i64)>(AssertSqlSafe(format!(
                "SELECT count(*) FILTER (WHERE org_id=$1),count(*) FILTER (WHERE org_id=$2) FROM {table}")))
                .bind(peer.org_id.as_str()).bind(OWNER).fetch_one(tx.conn()).await?;
            assert_eq!(counts, (mult, 0));
            assert_eq!(
                sqlx::query(
                    "UPDATE fin_journal_sequence SET committed_seq=committed_seq WHERE org_id=$1"
                )
                .bind(peer.org_id.as_str())
                .execute(tx.conn())
                .await?
                .rows_affected(),
                1
            );
            let e = sqlx::query(AssertSqlSafe(format!(
                "INSERT INTO {table}(org_id) VALUES($1)"
            )))
            .bind(OWNER)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("projection write")?;
            assert_eq!(
                e.as_database_error().and_then(|d| d.code()).as_deref(),
                Some("42501"),
                "{e}"
            );
            tx.rollback().await?;
        }
    }
    physical(pool, c).await
}

async fn compact(pool: &PgPool, c: &TenantCtx) -> Check {
    aifina_analytics::compact(
        &placement(pool, &[c]),
        c.tenant_id.to_string(),
        c.org_id.to_string(),
        1,
    )
    .await?;
    Ok(())
}
async fn http(pg: &TestPg19, c: &TenantCtx, cursor: &str) -> Check {
    // Sensitivity comes from the live persona, independently of the session hint.
    let (pool, app) = http_host::open_http_host(
        pg,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("reader", "primary_accountant")],
        |_| {},
    )
    .await?;
    for (pinned, status) in [(true, 200), (false, 403), (false, 200)] {
        let mut r = request();
        if pinned {
            r.cursor = Some(cursor.into());
        } else if status == 200 {
            r.filters["partialPolicy"] = json!("sealed_contour_partial");
        }
        let (actual, _, body) = http_host::http_post_as(
            &app,
            "reader",
            "/api/v1/analytics/query",
            "turnover-restricted",
            &serde_json::to_value(&r)?,
        )
        .await?;
        let v: Value = serde_json::from_slice(&body)?;
        assert_eq!(actual.as_u16(), status, "{v}");
        assert_eq!(body.as_ref(), canonicalize_jcs_bytes(&v)?);
        if status == 403 {
            assert_eq!(v["code"], snapshot::DENIED.0);
            assert_eq!(v["type"], snapshot::DENIED.1);
            assert_eq!(v["status"], 403);
            assert!(v.get("data").is_none());
        } else if pinned {
            assert_eq!(v["data"]["partialScope"], false);
            assert_eq!(
                v["data"]["rows"][7]["turnoverDr"],
                json!({"currency":"USD","minor":"1715"})
            );
        } else {
            assert_eq!(canonicalize_jcs_bytes(&v["data"])?, snapshot::sealed(None)?);
        }
    }
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn upgraded_serial_and_interrupted_snapshots() -> Check {
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("rollups", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let owner = TenantCtx {
        org_id: OrgId::parse(OWNER)?,
        ..ctx()
    };
    let peers = [
        TenantCtx {
            tenant_id: owner.tenant_id.clone(),
            ..ctx()
        },
        ctx(),
    ];
    let serial = ctx();
    let all = [&owner, &serial, &peers[0], &peers[1]];
    let admin = initialize(pg, &all).await?;
    upgrade::exercise(pg, &admin, &owner).await?;
    for c in all {
        let mut tx = begin_write_tx(&admin, &prologue(c)?).await?;
        sqlx::raw_sql(AssertSqlSafe(cash_and_receivable_accounts(
            c.org_id.as_str(),
            "USD",
        )))
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    for c in &peers {
        assert!(!command(&bus, c, post(1)).await?.1);
        compact(&pool, c).await?;
    }
    let (cursor, original) =
        snapshot::prefix(&q, &owner, async |call| send(&bus, &owner, call).await).await?;
    let reverse = snapshot::reversal(&original.0);
    let mut tx = begin_write_tx(&pool, &prologue(&owner)?).await?;
    journal::dispatch(
        tx.conn(),
        &owner,
        reverse.key,
        &reverse.body,
        &reverse.idempotency,
        1_780_000_000_000,
    )
    .await?
    .ok_or("missing handler")?;
    let counts: (i64, i64, i64, i64) = sqlx::query_as(COUNTS)
        .bind(OWNER)
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(counts, (50, 200, 200, 0));
    current(&q, &owner, 49).await?;
    tx.rollback().await?;
    drop((bus, q));
    pool.close().await;

    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    current(&q, &owner, 49).await?;
    let mut worker = prologue(&owner)?;
    worker.actor_id = "sys:rollup".into();
    worker.active_persona = "sys.worker".into();
    let mut batch = begin_write_tx(&pool, &worker).await?;
    sqlx::query("SELECT axioma.compact_turnover()")
        .execute(batch.conn())
        .await?;
    let counts: (i64, i64, i64, i64) = sqlx::query_as(COUNTS)
        .bind(OWNER)
        .fetch_one(batch.conn())
        .await?;
    assert_eq!(counts, (49, 196, 196, 98));
    let barrier = tokio::sync::Barrier::new(2);
    let (written, published) = tokio::join!(
        async {
            barrier.wait().await;
            command(&bus, &owner, reverse).await
        },
        async {
            barrier.wait().await;
            batch.commit().await
        }
    );
    published?;
    assert!(!written?.1);
    current(&q, &owner, 50).await?;
    scan(&pool, &owner, &q).await?;
    let (retry, issued) = snapshot::classified(async |call| send(&bus, &owner, call).await).await?;
    let before = snapshot::visibility(&q, &owner, &cursor).await?;
    stream(1..=50, async |call| send(&bus, &serial, call).await).await?;
    snapshot::classified(async |call| send(&bus, &serial, call).await).await?;
    assert_eq!(before, snapshot::visibility(&q, &serial, &cursor).await?);
    compact(&pool, &owner).await?;
    let closer = TenantCtx {
        active_role_id: "cfo".into(),
        ..owner.clone()
    };
    snapshot::close(async |call| send(&bus, &closer, call).await).await?;
    isolation(&pool, &q, &owner, &peers, &issued.0).await?;
    drop((bus, q));
    pool.close().await;

    database::apply_dp_ddl(&admin).await?;
    admin.close().await;
    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    replay(&issued, send(&bus, &owner, retry).await?);
    let e = bus
        .dispatch(&owner, envelope(post(59)))
        .await
        .err()
        .ok_or("accepted a posting in a closed period")?;
    assert_eq!(
        (e.status, e.code.as_str(), e.problem_type.as_str()),
        (
            409,
            "aifina.ledger.period_closed",
            "urn:aifina:problem:ledger:period-closed"
        )
    );
    compact(&pool, &owner).await?;
    isolation(&pool, &q, &owner, &peers, &issued.0).await?;
    assert_eq!(before, snapshot::visibility(&q, &owner, &cursor).await?);
    let original = query(
        &q,
        &owner,
        "fin.journal_entry",
        json!({"entryId":original.0}),
    )
    .await?;
    assert_eq!(
        original["posting"]["entries"][0]["lines"][0]["leg"]["amount"],
        json!({"currency":"USD","minor":"52"})
    );
    drop((bus, q));
    pool.close().await;
    http(pg, &owner, &cursor).await
}
