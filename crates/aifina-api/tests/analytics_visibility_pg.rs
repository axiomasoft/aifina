//! Runtime role, physical standby and transactional turnover disclosure.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, SemanticQuery};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx,
    adapters::journal::{self, analytics},
    begin_read_tx, begin_write_tx, metadata_database as database,
};
use aifina_testkit::{
    TestPg19,
    analytics_visibility_scenario::*,
    document_scenario::Call,
    journal_compaction_scenario::{
        COUNTS, Check, DELTAS, DIRECT, Fact, HISTORY, Issued, LEGACY, OWNER, recovered, replay,
    },
};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "journal_compaction_pg/history.rs"]
mod history;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
#[path = "analytics_visibility_pg/latency.rs"]
mod latency;
#[path = "analytics_visibility_pg/standby.rs"]
mod standby;
const DB: &str = "analytics_visibility";
static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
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
async fn audit(pool: &PgPool, c: &TenantCtx) -> Check<(i64, i64)> {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let result = sqlx::query_as(AUDITS)
        .bind(c.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(result)
}
async fn http(app: &axum::Router, day: u8, status: u16, code: &str) -> Check {
    let (actual, _, body) = http_host::post(
        app,
        "/api/v1/analytics/query",
        "visibility-read",
        &serde_json::to_value(request(day, true, false))?,
    )
    .await?;
    let value: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(body.as_ref(), canonicalize_jcs_bytes(&value)?);
    assert_eq!(actual.as_u16(), status, "{value}");
    if status == 200 {
        full(
            aifina_ports::QueryPage {
                data: value["data"].to_owned(),
                next_cursor: None,
            },
            day,
            true,
            100,
        )?;
    } else {
        assert_eq!(value["status"], status);
        assert_eq!(value["code"], code);
        assert_eq!(
            value["type"],
            format!("urn:axioma:problem:unknown:{}", code.replace('.', ":"))
        );
        assert!(value.get("data").is_none());
        for hidden in ["rows", "turnoverDr", "__SEALED__", "reject_audit", "acv_"] {
            assert!(!value.to_string().contains(hidden));
        }
    }
    Ok(())
}
async fn faults(pg: &TestPg19, admin: &PgPool, pool: &PgPool, c: &TenantCtx) -> Check {
    let (api, app) = http_host::host(pg, &reader(c, A, true)).await?;
    let before = audit(pool, c).await?;
    http(&app, 8, 200, "").await?;
    let expected = (before.0 + 1, before.1 + 6);
    http(&app, 6, 403, PARTIAL).await?;
    assert_eq!(audit(pool, c).await?, expected);
    sqlx::raw_sql(
        "CREATE FUNCTION reject_audit() RETURNS trigger LANGUAGE plpgsql AS $$
       BEGIN RAISE EXCEPTION 'reject_audit' USING ERRCODE='P0001'; END $$",
    )
    .execute(admin)
    .await?;
    for ddl in [
        "CREATE TRIGGER reject_audit BEFORE INSERT ON authz_read_audit FOR EACH ROW EXECUTE FUNCTION reject_audit()",
        "CREATE CONSTRAINT TRIGGER reject_audit AFTER INSERT ON authz_read_audit DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reject_audit()",
    ] {
        sqlx::raw_sql(ddl).execute(admin).await?;
        http(&app, 8, 503, AUDIT).await?;
        assert_eq!(audit(pool, c).await?, expected);
        sqlx::raw_sql("DROP TRIGGER reject_audit ON authz_read_audit")
            .execute(admin)
            .await?;
    }
    drop(app);
    api.close().await;
    Ok(())
}
async fn isolation(
    pool: &PgPool,
    c: &TenantCtx,
    peers: &[TenantCtx],
    q: &dyn SemanticQuery,
) -> Check {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    assert!(sqlx::query_scalar::<_,bool>("SELECT current_user='aifina_runtime' AND NOT rolbypassrls AND NOT rolsuper
        AND pg_has_role(current_user,'axioma_app','MEMBER') FROM pg_roles WHERE rolname=current_user").fetch_one(tx.conn()).await?);
    for table in [
        "fin_posting_group",
        "fin_journal_entry",
        "fin_journal_line",
        "fin_journal_corr_pair",
        "fin_entry_seal",
        "rpt_turnover_bucket",
        "rpt_bucket_delta",
        "authz_read_audit",
    ] {
        assert!(sqlx::query_scalar::<_,bool>("SELECT c.relrowsecurity AND c.relforcerowsecurity AND
          count(*) FILTER(WHERE p.polname='axg_tenant' AND NOT p.polpermissive)=1 AND
          count(*) FILTER(WHERE p.polname='axg_scope_select' AND p.polpermissive)=1 AND
          (c.relname='authz_read_audit' OR count(*) FILTER(WHERE p.polname LIKE 'journal_%' AND NOT p.polpermissive)=1)
          FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1)
          AND p.polroles=ARRAY['axioma_app'::regrole::oid] GROUP BY c.oid").bind(table).fetch_one(tx.conn()).await?,"{table}");
    }
    assert_eq!(counts(&mut tx, OWNER).await?, (35, 70, 70, 70));
    tx.commit().await?;
    for (peer, n) in peers.iter().zip([11, 17]) {
        isolated(q, peer, n).await?;
        let mut tx = begin_write_tx(pool, &prologue(peer)?).await?;
        assert_eq!(counts(&mut tx, peer.org_id.as_str()).await?, (1, 2, 2, 0));
        assert_eq!(counts(&mut tx, OWNER).await?, (0, 0, 0, 0));
        let e=sqlx::query("SELECT axioma.fn_record_authz_read_audit($1,1,$2,$3,'human',NULL,'analytics','analytics.turnover','sensitive_article','semantic_query',1)")
            .bind(aifina_core::PrefixedUlid::generate("aud")?.as_str()).bind(OWNER).bind(peer.actor_id.as_str())
            .execute(tx.conn()).await.err().ok_or("foreign audit accepted")?;
        assert_eq!(
            e.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
    }
    for (dirs, sensitive, visible) in [
        ("*", true, 35),
        (A, true, 25),
        (B, true, 1),
        ("*", false, 28),
        ("", false, 0),
    ] {
        let mut tx = begin_read_tx(pool, &prologue(&reader(c, dirs, sensitive))?).await?;
        assert_eq!(
            counts(&mut tx, OWNER).await?,
            (35, 2 * visible, 2 * visible, 2 * visible),
            "{dirs}/{sensitive}"
        );
        let pairs: i64 =
            sqlx::query_scalar("SELECT count(*) FROM fin_journal_corr_pair WHERE org_id=$1")
                .bind(OWNER)
                .fetch_one(tx.conn())
                .await?;
        assert_eq!(pairs, visible);
        tx.commit().await?;
    }
    Ok(())
}
#[tokio::test]
async fn disclosure_across_runtime_transactions() -> Check {
    let pg = SERVER
        .get_or_init(|| TestPg19::start_with_standby_port("visibility", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let owner = TenantCtx {
        org_id: OrgId::parse(OWNER)?,
        ..ctx()
    };
    let c = &owner;
    let peers = [
        TenantCtx {
            tenant_id: c.tenant_id.clone(),
            ..ctx()
        },
        ctx(),
    ];
    let all = [c, &peers[0], &peers[1]];
    let admin = initialize(pg, &all).await?;
    history::upgrade(pg, &admin).await?;
    for o in all {
        let mut tx = begin_write_tx(&admin, &prologue(o)?).await?;
        sqlx::raw_sql(AssertSqlSafe(setup(&o.org_id)?))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }
    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    for (peer, n) in peers.iter().zip([11, 17]) {
        assert!(!command(&bus, peer, posting(12, 1, 1, n)?).await?.1);
    }
    seed(async |call| send(&bus, c, call).await).await?;
    verify(&q, c).await?;
    faults(pg, &admin, &pool, c).await?;
    let scoped = reader(c, A, false);
    let mut tx = begin_write_tx(&pool, &prologue(c)?).await?;
    let call = last()?;
    assert!(
        journal::dispatch(
            tx.conn(),
            c,
            call.key,
            &call.body,
            &call.idempotency,
            1_780_000_000_000
        )
        .await?
        .is_some()
    );
    assert_eq!(counts(&mut tx, OWNER).await?, (35, 70, 70, 0));
    sealed(q.execute(&scoped, request(10, false, true)).await?, None)?;
    tx.rollback().await?;
    sealed(q.execute(&scoped, request(10, false, true)).await?, None)?;
    let issued = standby::exercise(pg, &pool, &bus, c).await?;
    analytics::compact(
        &placement(&pool, &all),
        c.tenant_id.to_string(),
        OWNER.into(),
        1,
    )
    .await?;
    isolation(&pool, c, &peers, &q).await?;
    let after = audit(&pool, c).await?;
    admin.close().await;
    drop((q, bus));
    pool.close().await;
    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    replay(&issued, send(&bus, c, last()?).await?);
    assert_eq!(audit(&pool, c).await?, after);
    sealed(
        q.execute(&scoped, request(10, false, true)).await?,
        Some(100),
    )?;
    verify(&q, c).await?;
    isolation(&pool, c, &peers, &q).await?;
    let id = query(
        &q,
        c,
        "fin.journal_entry",
        serde_json::json!({"entryId":issued.0}),
    )
    .await?;
    assert_eq!(id["identities"][0]["id"], issued.0);
    for peer in &peers {
        assert!(
            query(
                &q,
                peer,
                "fin.journal_entry",
                serde_json::json!({"entryId":issued.0})
            )
            .await?
            .is_null()
        );
    }
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    cells(&q, &peers[0], async |sql: String| {
        let mut tx = begin_write_tx(&admin, &prologue(&peers[0])?).await?;
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
        tx.commit().await?;
        Ok(())
    })
    .await?;
    admin.close().await;
    drop((q, bus));
    pool.close().await;
    latency::measure(pg).await
}
