//! Runtime-role persona pages over authenticated Axum and a reopened PG19 pool.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod http;
#[expect(dead_code, reason = "Use typed SemanticQuery for persona resolution")]
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/persona_cash.rs"]
mod persona_cash;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{BusinessDate, TenantCtx, canonicalize_jcs_bytes};
use aifina_store_pg::{
    TenantPrologueCtx, metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
};
use aifina_testkit::TestPg19;
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use journal_host::*;
use persona_cash::*;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
use tower::ServiceExt;
const DB: &str = "persona_cash";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();

fn denied(raw: &[u8], code: &str, kind: &str) -> Check {
    let p: Value = serde_json::from_slice(raw)?;
    assert_eq!(p["status"], 403, "{p}");
    assert_eq!(p["code"], code);
    assert_eq!(p["type"], kind);
    assert_eq!(canonicalize_jcs_bytes(&p)?, raw);
    Ok(())
}

async fn screens(pg: &TestPg19, c: &TenantCtx, day: BusinessDate) -> Check {
    let clock = day.to_utc_midnight_ms()? / 1000;
    let (pool, app) = http::open_http_host(
        pg,
        DB,
        c,
        placement,
        licensed_bus::licensed_bus,
        &[("owner", "owner"), ("chief", "chief_accountant")],
        |state| state.set_clock_override_epoch_secs(Some(clock)),
    )
    .await?;
    for (token, key, status) in [
        ("chief", CHIEF, 200),
        ("chief", OWNER, 403),
        ("owner", OWNER, 200),
        ("owner", CHIEF, 403),
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::get(format!("/api/v1/ui/screens/{key}"))
                    .header("Authorization", format!("Bearer {token}"))
                    .body(Body::empty())?,
            )
            .await?;
        let actual = r.status().as_u16();
        let raw = r.into_body().collect().await?.to_bytes();
        assert_eq!(actual, status, "{}", String::from_utf8_lossy(&raw));
        if status == 200 {
            page(&raw, key)?;
        } else {
            denied(
                &raw,
                "aifina.auth.permission_denied",
                "urn:axioma:problem:auth:permission-denied",
            )?;
        }
    }
    let (status, replay, raw) = http::http_post_as(
        &app,
        "owner",
        "/api/v1/bank/payment-orders/pay_01J00000000000000000000042/push-draft",
        "owner-without-proof",
        &json!({}),
    )
    .await?;
    assert_eq!(
        (status.as_u16(), replay),
        (403, false),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    denied(
        &raw,
        "aifina.auth.ai_execution_forbidden",
        "urn:axioma:problem:auth:ai-execution-forbidden",
    )?;
    let mut tx = begin_read_tx(
        &pool,
        &TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?,
    )
    .await?;
    let jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM bnk_sync_job WHERE org_id=$1 AND job_kind='DRAFT'",
    )
    .bind(c.org_id.as_str())
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(jobs, 0);
    tx.commit().await?;
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn role_specific_screens_and_unsigned_draft_denial() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("persona", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let mut c = ctx();
    let mut sibling = ctx();
    sibling.tenant_id = c.tenant_id.clone();
    let other = ctx();
    let day = today()?;
    let admin = initialize(pg, &[&c, &sibling, &other]).await?;
    let (sql, credit) = facts(&c.org_id, day)?;
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING").execute(&admin).await?;
    let mut tx = begin_write_tx(
        &admin,
        &TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?,
    )
    .await?;
    sqlx::query("UPDATE core_organization SET country_jurisdiction_id='RU',functional_currency='RUB' WHERE id=$1")
        .bind(c.org_id.as_str()).execute(tx.conn()).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    admin.close().await;
    let (pool, bus, reads) = open(pg, &[&c]).await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &[&c]))?;
    c.active_role_id = "org_admin".into();
    licensed_bus::activate_license(&bus, &c, 1).await?;
    c.active_role_id = "chief_accountant".into();
    assert!(!command(&bus, &c, credit).await?.1);
    c.active_role_id = "owner".into();
    permissions(&reads, &c, day).await?;
    let paired: Vec<(bool, String)> = sqlx::query_as(
        "SELECT polpermissive,polcmd::text FROM pg_policy
         WHERE polrelid='public.tax_obligation'::regclass
         AND polroles=ARRAY['axioma_app'::regrole::oid] AND polcmd IN ('*','r')
         ORDER BY polpermissive",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(paired, [(false, "*".into()), (true, "r".into())]);
    for (who, count) in [(&c, 4), (&sibling, 0), (&other, 0)] {
        let mut tx = begin_read_tx(
            &pool,
            &TenantPrologueCtx::from_verified_tenant_ctx(who, 1, false)?,
        )
        .await?;
        let result: (bool, bool, bool, i64) = sqlx::query_as(
            "SELECT pg_has_role(current_user,'axioma_app','member'),
            (SELECT rolbypassrls FROM pg_roles WHERE rolname=current_user),
            (SELECT relforcerowsecurity FROM pg_class WHERE oid='tax_obligation'::regclass),
            (SELECT count(*) FROM tax_obligation WHERE org_id=$1)",
        )
        .bind(c.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(result, (true, false, true, count));
        tx.commit().await?;
    }
    drop((bus, reads));
    pool.close().await;
    screens(pg, &c, day).await
}
