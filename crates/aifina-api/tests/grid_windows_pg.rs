//! Account-card HTTP contract over the live application role and a single PG19 host.
#![forbid(unsafe_code)]
#![cfg(test)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, SemanticQuery};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx, adapters::journal, begin_read_tx, begin_write_tx,
    metadata_database as database,
};
use aifina_store_sqlite::adapters::reports::LINES;
use aifina_testkit::{
    TestPg19,
    document_scenario::Call,
    grid_windows_scenario::{self as grid, Boundary, request},
    journal_compaction_scenario::*,
    journal_fixture::cash_and_receivable_accounts,
    report_delivery_scenario::card,
};
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
use tower::ServiceExt;
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "journal_compaction_pg/history.rs"]
mod history;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
const DB: &str = "grid_windows";
static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const WINDOW: &str = "/api/v1/analytics/grid-window";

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
        r.data["entryId"].as_str().ok_or("entry")?.into(),
        r.cmd_receipt_id.to_string(),
        r.idempotency_replayed,
    ))
}
async fn fetch(app: &Router, q: Value, status: u16) -> Check<Value> {
    post_json(app, WINDOW, q, status).await
}

async fn post_json(app: &Router, path: &str, q: Value, status: u16) -> Check<Value> {
    let (actual, _, raw) = http_host::post(app, path, "window-read", &q).await?;
    let v: Value = serde_json::from_slice(&raw)?;
    assert_eq!(actual.as_u16(), status, "{v}");
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&v)?);
    if status != 200 {
        assert_eq!(v["status"], status);
    }
    Ok(v)
}

async fn preview(app: &Router) -> Check {
    let bad = Request::post(WINDOW)
        .header("Content-Type", "application/json")
        .body(Body::from("{}"))?;
    let denied = app.clone().oneshot(bad).await?;
    assert_eq!(denied.status(), 401);
    let problem: Value = serde_json::from_slice(&denied.into_body().collect().await?.to_bytes())?;
    assert_eq!(problem["code"], "aifina.auth.unauthenticated");
    let req = Request::get("/api/v1/ui/screens/ledger.manual_memo")
        .header("Authorization", "Bearer metadata-session")
        .body(Body::empty())?;
    let r = app.clone().oneshot(req).await?;
    assert_eq!(r.status(), 200);
    let bytes = r.into_body().collect().await?.to_bytes();
    let schema: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&schema)?);
    grid::screen(&schema);
    let path = "/api/v1/ui/form-preview";
    let submit = |q, status| post_json(app, path, q, status);
    let v = submit(grid::edit(1, "17"), 200).await?;
    assert_eq!(
        v,
        json!({"ackClientOpId":"cmd_00000000000000000000000001","sequence":1,"cascadeGen":1,
        "patch":[{"op":"add","path":"/rows/row_00000000000000000000000001/amount","value":{"minor":"17","currency":"USD"}}]})
    );
    let mut invalid = grid::edit(2, "91");
    invalid["field"] = "a/b".into();
    assert_eq!(
        submit(invalid, 422).await?["code"],
        "axioma.studio.invalid_edit"
    );
    let accepted = submit(grid::edit(3, "91"), 200).await?;
    assert_eq!(accepted["sequence"], 2);
    assert_eq!(accepted["patch"][0]["value"]["minor"], "91");
    assert_eq!(
        submit(grid::edit(4, "9007199254740993"), 422).await?["code"],
        "aifina.validation.invalid_payload"
    );
    let mut foreign_prefix = grid::edit(5, "5");
    foreign_prefix["clientOpId"] = "row_00000000000000000000000005".into();
    for stale in [
        grid::edit(1, "5"),
        grid::edit(2, "5"),
        grid::edit(3, "5"),
        grid::edit(3, "9007199254740993"),
        foreign_prefix,
    ] {
        assert_eq!(
            submit(stale, 409).await?["code"],
            "aifina.studio.stale_edit"
        );
    }
    let retry = submit(grid::edit(4, "93"), 200).await?;
    assert_eq!(retry["sequence"], 3);
    assert_eq!(
        retry["patch"][0]["value"],
        json!({"minor":"93","currency":"USD"})
    );
    for limit in [79, 201] {
        let mut bad = request(7);
        bad["limit"] = limit.into();
        assert_eq!(
            fetch(app, bad, 422).await?["code"],
            "axioma.analytics.invalid_grid_window"
        );
    }
    let mut large = request(7);
    large["limit"] = 200.into();
    let page = fetch(app, large, 200).await?;
    assert_eq!(page["rows"].as_array().ok_or("large")?.len(), 82);
    assert_eq!(page["cursor"], Value::Null);
    Ok(())
}

async fn isolation(pool: &PgPool, c: &TenantCtx, peers: &[TenantCtx]) -> Check {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let runtime:bool=sqlx::query_scalar("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER')
        AND NOT rolbypassrls AND NOT rolsuper AND current_setting('server_version_num')::int/10000=19
        FROM pg_roles WHERE rolname=current_user").fetch_one(tx.conn()).await?;
    assert!(runtime);
    for table in [
        "fin_journal_sequence",
        "fin_journal_entry",
        "fin_journal_line",
        "fin_entry_seal",
        "fin_account_version",
        "cmd_receipt",
    ] {
        let paired: bool = sqlx::query_scalar(
            "SELECT c.relrowsecurity AND c.relforcerowsecurity AND
          count(*) FILTER(WHERE p.polname='axg_tenant' AND NOT polpermissive)=1 AND
          count(*) FILTER(WHERE p.polname='axg_scope_select' AND polpermissive)=1
          FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1)
          AND p.polroles=ARRAY['axioma_app'::regrole::oid] GROUP BY c.oid",
        )
        .bind(table)
        .fetch_one(tx.conn())
        .await?;
        assert!(paired, "{table}");
    }
    let sql = LINES.replace("json_array(", "json_build_array(");
    assert!(!sql.to_ascii_uppercase().contains("OFFSET"));
    let plan: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!("EXPLAIN {sql}")))
        .bind(OWNER)
        .bind("MGMT")
        .bind("USD")
        .bind("2026-03-01")
        .bind("2026-03-31")
        .bind(41_i64)
        .fetch_all(tx.conn())
        .await?;
    assert!(plan.iter().any(|s| s.contains("fin_journal_entry")));
    eprintln!(
        "PG19 plan {}",
        plan.iter()
            .filter(|s| s.contains("Scan"))
            .map(|s| s.trim())
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_eq!(counts(&mut tx, OWNER).await?, (42, 168, 168, 0));
    tx.commit().await?;
    for p in peers {
        let mut tx = begin_write_tx(pool, &prologue(p)?).await?;
        assert_eq!(counts(&mut tx, p.org_id.as_str()).await?, (1, 4, 4, 0));
        assert_eq!(counts(&mut tx, OWNER).await?, (0, 0, 0, 0));
        let write = |org: &str| {
            sqlx::query(
                "UPDATE fin_journal_sequence SET committed_seq=committed_seq WHERE org_id=$1",
            )
            .bind(org.to_owned())
        };
        assert_eq!(
            write(p.org_id.as_str())
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        assert_eq!(write(OWNER).execute(tx.conn()).await?.rows_affected(), 0);
        let err =
            sqlx::query("INSERT INTO fin_journal_sequence(org_id,committed_seq) VALUES($1,1)")
                .bind(OWNER)
                .execute(tx.conn())
                .await
                .expect_err("rejected foreign insert");
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501"),
            "{err}"
        );
        tx.rollback().await?;
    }
    Ok(())
}

#[tokio::test]
async fn authenticated_windows_across_interruption_race_and_replay() -> Check {
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("grid", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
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
    let serial = ctx();
    let all = [&c, &peers[0], &peers[1], &serial];
    let admin = initialize(pg, &all).await?;
    history::upgrade(pg, &admin).await?;
    let legacy = TenantCtx {
        org_id: OrgId::parse(LEGACY)?,
        ..ctx()
    };
    let (old, _, reads) = open_in(pg, &[&legacy], "journal_backfill").await?;
    let mut legacy_card = card();
    legacy_card.filters["accountId"] = "acc_01J00000000000000000000001".into();
    grid::history(&reads.execute(&legacy, legacy_card).await?.data)?;
    drop(reads);
    old.close().await;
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
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    for peer in &peers {
        assert!(!command(&bus, peer, post(3)).await?.1);
    }
    stream(1..=42, async |call| send(&bus, &serial, call).await).await?;
    stream(1..=41, async |call| send(&bus, &c, call).await).await?;
    let (http, app) = http_host::host(pg, &c).await?;
    preview(&app).await?;
    let boundary = Boundary::first(&fetch(&app, request(7), 200).await?)?;
    let mut tx = begin_write_tx(&pool, &prologue(&c)?).await?;
    let call = post(42);
    journal::dispatch(
        tx.conn(),
        &c,
        call.key,
        &call.body,
        &call.idempotency,
        1_780_000_000_000,
    )
    .await?
    .ok_or("staged")?;
    assert_eq!(counts(&mut tx, OWNER).await?, (42, 168, 168, 0));
    boundary.tail(&fetch(&app, boundary.next(), 200).await?)?;
    tx.rollback().await?;
    drop((bus, q, app));
    http.close().await;
    pool.close().await;

    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    let (http, app) = http_host::host(pg, &c).await?;
    Boundary::first(&fetch(&app, request(7), 200).await?)?;
    let barrier = tokio::sync::Barrier::new(3);
    let commit = async || {
        barrier.wait().await;
        send(&bus, &c, post(42)).await
    };
    let read = async {
        barrier.wait().await;
        fetch(&app, boundary.next(), 200).await
    };
    let (a, b, tail) = tokio::try_join!(commit(), commit(), read)?;
    let (issued, duplicate) = if a.2 { (b, a) } else { (a, b) };
    replay(&issued, duplicate);
    boundary.tail(&tail)?;
    boundary
        .verify(async |v, status| fetch(&app, v, status).await)
        .await?;
    drop((bus, q, app));
    http.close().await;
    pool.close().await;

    let (pool, bus, q) = open(pg, &all).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &all))?;
    replay(&issued, send(&bus, &c, post(42)).await?);
    let entry = query(&q, &c, "fin.journal_entry", json!({"entryId":issued.0})).await?;
    assert_eq!(entry["identities"][0]["id"], issued.0);
    isolation(&pool, &c, &peers).await?;
    let (http, app) = http_host::host(pg, &c).await?;
    let mut pinned = request(7);
    pinned["pinnedWatermark"] = "41".into();
    Boundary::first(&fetch(&app, pinned, 200).await?)?;
    boundary
        .verify(async |v, status| fetch(&app, v, status).await)
        .await?;
    grid::serial(&q, &serial, &c).await?;
    grid::seal(async |call| {
        assert!(!command(&bus, &c, call).await?.1);
        Ok(())
    })
    .await?;
    grid::restricted(&q, &c, &peers).await?;
    drop((bus, q, app));
    http.close().await;
    pool.close().await;
    Ok(())
}
