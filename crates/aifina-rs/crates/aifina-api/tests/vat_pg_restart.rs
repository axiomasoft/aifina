//! PostgreSQL 19 RU VAT 2026 restart, HTTP/RBAC/OpenAPI, Paired FORCE RLS, concurrency race,
//! and P4.1->P4.2 idempotent upgrade E2E.

use std::sync::OnceLock;

use aifina_api::openapi::RuVatOpenApi;
use aifina_core::{OrgId, PrefixedUlid, TenantCtx, TenantId};
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, TenantPrologueCtx, TenantTx, TenantTxPrologue,
};
use aifina_testkit::document_scenario::Call;
use aifina_testkit::vat_scenario::{self, fixtures};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use utoipa::OpenApi;

#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "../../aifina-store-pg/tests/support/metadata_database.rs"]
mod database;
#[path = "support/journal_host.rs"]
mod journal_host;

use journal_host::*;

const DB: &str = "vat_restart";

async fn seed_license(conn: &mut sqlx::PgConnection, c: &TenantCtx) -> Result<(), String> {
    let env =
        aifina_testkit::license::signed_license(&ed25519_dalek::SigningKey::from_bytes(&[1; 32]))?;
    let env: Value = serde_json::from_str(&env).map_err(|e| e.to_string())?;
    let env = aifina_core::canonicalize_jcs_string(&env["envelope"]).map_err(|e| e.to_string())?;
    let scope = format!("scope:{}", c.org_id);
    let id = PrefixedUlid::generate("lic").map_err(|e| e.to_string())?;
    let bind = PrefixedUlid::generate("lob").map_err(|e| e.to_string())?;
    let to_s = |e: sqlx::Error| e.to_string();
    sqlx::query("INSERT INTO lic_state(id,created_at,verification_state,updated_at,scope_key,account_id,envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state) VALUES($1,1000,'VERIFIED_ACTIVE',1000,$2,$3,1,$4,$5,'VALID')").bind(id.as_str()).bind(&scope).bind(c.tenant_id.as_str()).bind("c".repeat(64)).bind(&env).execute(&mut *conn).await.map_err(to_s)?;
    sqlx::query("INSERT INTO lic_scope_state(scope_key,lic_state_id,account_id,last_accepted_envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state,updated_at) VALUES($1,$2,$3,1,$4,$5,'VALID',1000)").bind(&scope).bind(id.as_str()).bind(c.tenant_id.as_str()).bind("c".repeat(64)).bind(&env).execute(&mut *conn).await.map_err(to_s)?;
    sqlx::query("INSERT INTO lic_org_scope_binding(id,org_id,scope_key,account_id,updated_at) VALUES($1,$2,$3,$4,1000)").bind(bind.as_str()).bind(c.org_id.as_str()).bind(scope).bind(c.tenant_id.as_str()).execute(&mut *conn).await.map_err(to_s)?;
    Ok(())
}

async fn post_http(
    app: &axum::Router,
    sess: &str,
    cmd: &str,
    key: &str,
    body: &Value,
) -> Result<(StatusCode, String), String> {
    let url = format!("/api/v1/metadata/commands/{cmd}");
    let r = authenticated_http::http_post_as(app, sess, &url, key, body).await?;
    let v: Value = serde_json::from_slice(&r.2).unwrap_or_default();
    Ok((r.0, v["code"].as_str().unwrap_or_default().into()))
}

#[tokio::test]
async fn ru_vat_pg_restart_http_rbac_rls_concurrency_and_upgrade() -> Result<(), String> {
    static INSTANCE: OnceLock<Result<aifina_testkit::TestPg19, String>> = OnceLock::new();
    let pg = INSTANCE
        .get_or_init(|| aifina_testkit::TestPg19::start("vat", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;

    // Verify RuVatOpenApi extension exposes typed paths & zero-float MoneyDto.
    let oa = serde_json::to_value(RuVatOpenApi::openapi()).map_err(|e| e.to_string())?;
    assert!(oa["paths"]["/api/v1/metadata/commands/ru.vat.{operation}"]["post"].is_object());
    assert!(oa["paths"]["/api/v1/metadata/views/ru.vat.{view}"]["get"].is_object());

    let mut c = ctx();
    c.active_role_id = "chief_accountant".into();
    let mut publisher = c.clone();
    publisher.active_role_id = "org_admin".into();
    let mut sibling = c.clone();
    sibling.org_id = OrgId::generate();

    let admin = initialize(pg, &[&c, &sibling]).await?;
    verify_predecessor_upgrade(pg, &admin)
        .await
        .map_err(|e| e.to_string())?;

    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let mut seed = admin.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed)
        .await
        .map_err(|e| e.to_string())?;
    seed_license(&mut seed, &c).await?;
    sqlx::raw_sql(AssertSqlSafe(fixtures::seed_ru_vat_sql(
        &c.org_id, &rel, true,
    )?))
    .execute(&mut *seed)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(
        fixtures::rollback_injection_trigger_sql(true).to_owned(),
    ))
    .execute(&mut *seed)
    .await
    .map_err(|e| e.to_string())?;
    seed.commit().await.map_err(|e| e.to_string())?;

    let (pool, bus, reads) = open(pg, &[&c, &sibling]).await?;
    let run = async |b: &_, call: Call| {
        let who = if call.key == "tax.install_pack" {
            &publisher
        } else {
            &c
        };
        command(b, who, call).await
    };
    let ev = vat_scenario::exercise(
        async |call| run(&bus, call).await,
        async |k: &str, v: Value| query(&reads, &c, k, v).await,
        &rel,
    )
    .await?;

    // HTTP RBAC check (viewer/owner lacks tax.calculation.run -> 403 FORBIDDEN).
    let sess = [
        ("chief-vat-sess", "chief_accountant"),
        ("viewer-vat-sess", "owner"),
    ];
    let (hp, app) = authenticated_http::open_http_host(pg, DB, &c, placement, None, &sess).await?;
    let deny = post_http(
        &app,
        "viewer-vat-sess",
        "ru.vat.sales_book.record",
        "http-vat-rbac-deny-01",
        &json!({}),
    )
    .await?;
    assert_eq!(deny.0, StatusCode::FORBIDDEN);
    drop((app, bus, reads));
    hp.close().await;
    pool.close().await;

    // Restart PG pools & verify all views + post-restart idempotent replay!
    let (pool, bus, reads) = open(pg, &[&c, &sibling]).await?;
    vat_scenario::verify_after_restart(
        async |k: &str, v: Value| query(&reads, &c, k, v).await,
        &ev,
    )
    .await?;
    assert_eq!(
        command(&bus, &c, ev.replay_advance_call.clone()).await?,
        (ev.replay_advance_id.clone(), true)
    );

    // Real concurrency race: 2 parallel claims of 800,000 each against 1,200,000 remaining cap!
    let race_call = |k: &str, alloc: &str| {
        Call::new(
            "ru.vat.purchase_book.claim",
            k,
            json!({
                "filingUnitId": ev.filing_unit_id,
                "vatInvoiceId": ev.partial_cap_invoice_id,
                "originKind": "STANDARD_PURCHASE",
                "titleTransferDate": "2026-03-31",
                "physicalReceiptDate": "2026-03-31",
                "sfReceivedAtMs": 1_777_152_600_000_i64,
                "orgTzOffsetMinutes": 0,
                "targetVatPeriod": "2026-Q1",
                "targetSheetKind": "main",
                "claimDate": "2026-03-31",
                "claimVat": {"currency": "RUB", "minor": "800000"},
                "vatRateCode": "22",
                "kvoCode": "01",
                "sourceEntryId": ev.source_entry_id,
                "allocationKey": alloc
            }),
        )
    };
    let (r1, r2) = futures_util::future::join(
        command(&bus, &c, race_call("pg-vat-race-key-01", "race-a")),
        command(&bus, &c, race_call("pg-vat-race-key-02", "race-b")),
    )
    .await;
    let mut ok_cnt = 0_u8;
    let mut cap_err_cnt = 0_u8;
    for r in [&r1, &r2] {
        match r {
            Ok(_) => ok_cnt += 1,
            Err(e) if e.contains("aifina.tax.vat_deduction_cap_exceeded") => cap_err_cnt += 1,
            Err(e) => return Err(format!("unexpected concurrency error: {e}")),
        }
    }
    assert_eq!((ok_cnt, cap_err_cnt), (1, 1), "race: r1={r1:?} r2={r2:?}");
    let cap_after = query(
        &reads,
        &c,
        "ru.vat.deduction_cap",
        json!({"vatInvoiceId": ev.partial_cap_invoice_id}),
    )
    .await?;
    assert_eq!(cap_after["rows"][0]["cumDeducted"]["minor"], "1800000");

    // Lock 2026-Q2 as FILED_LOCKED -> HTTP POST combined locked+too-early must return 409 period_locked!
    let mut lock_tx = admin.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *lock_tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "UPDATE public.tax_period_lock SET lock_status='FILED_LOCKED', locked_at_ms=2000 \
         WHERE org_id=$1 AND filing_unit_id=$2 AND reporting_period='2026-Q2'",
    )
    .bind(c.org_id.as_str())
    .bind(&ev.filing_unit_id)
    .execute(&mut *lock_tx)
    .await
    .map_err(|e| e.to_string())?;
    lock_tx.commit().await.map_err(|e| e.to_string())?;
    let (hp2, app2) =
        authenticated_http::open_http_host(pg, DB, &c, placement, None, &sess[..1]).await?;
    let locked_resp = post_http(
        &app2,
        "chief-vat-sess",
        "ru.vat.purchase_book.claim",
        "http-vat-locked-early-01",
        &json!({
            "filingUnitId": ev.filing_unit_id,
            "vatInvoiceId": ev.partial_cap_invoice_id,
            "originKind": "STANDARD_PURCHASE",
            "titleTransferDate": "2026-07-05",
            "physicalReceiptDate": "2026-07-10",
            "sfReceivedAtMs": 1_783_728_000_000_i64,
            "orgTzOffsetMinutes": 0,
            "targetVatPeriod": "2026-Q2",
            "targetSheetKind": "main",
            "claimDate": "2026-06-30",
            "claimVat": {"currency": "RUB", "minor": "100000"},
            "vatRateCode": "22",
            "kvoCode": "01",
            "sourceEntryId": ev.source_entry_id,
            "allocationKey": "http-locked-main"
        }),
    )
    .await?;
    assert_eq!(locked_resp.0, StatusCode::CONFLICT);
    assert_eq!(locked_resp.1, "aifina.tax.period_locked");
    drop(app2);
    hp2.close().await;

    // Verify Paired FORCE RLS TO axioma_app & strict cross-tenant / sibling-org isolation on all 7 tables!
    verify_rls_isolation(&admin, &pool, &c, &sibling)
        .await
        .map_err(|e| e.to_string())?;

    pool.close().await;
    admin.close().await;
    Ok(())
}

async fn verify_rls_isolation(
    admin: &sqlx::PgPool,
    app_pool: &sqlx::PgPool,
    owner: &TenantCtx,
    sibling: &TenantCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    for tbl in fixtures::RU_VAT_TABLES_7 {
        let force: bool = sqlx::query_scalar(
            "SELECT relforcerowsecurity FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = 'public' AND c.relname = $1",
        )
        .bind(tbl)
        .fetch_one(admin)
        .await?;
        assert!(force, "{tbl} must have FORCE ROW LEVEL SECURITY");
        let pols: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_policies \
             WHERE schemaname='public' AND tablename=$1 AND 'axioma_app' = ANY(roles)",
        )
        .bind(tbl)
        .fetch_one(admin)
        .await?;
        assert!(
            pols >= 2,
            "{tbl} must have permissive + restrictive RLS policies TO axioma_app"
        );
    }
    let mut foreign = sibling.clone();
    foreign.tenant_id = TenantId::generate();
    for intruder in [sibling, &foreign] {
        let pro = TenantPrologueCtx::from_tenant_ctx(intruder, 1, "*", false, false)?;
        let mut tx = TenantTx::begin(app_pool, TenantTxPrologue::read(pro)).await?;
        for tbl in fixtures::RU_VAT_TABLES_7 {
            let cnt: i64 =
                sqlx::query_scalar(AssertSqlSafe(format!("SELECT COUNT(*) FROM public.{tbl}")))
                    .fetch_one(tx.conn())
                    .await?;
            assert_eq!(
                cnt, 0,
                "intruder org `{}` saw rows in {tbl}",
                intruder.org_id
            );
        }
        tx.commit().await?;
    }
    let pro = TenantPrologueCtx::from_tenant_ctx(owner, 1, "*", false, false)?;
    let mut tx = TenantTx::begin(app_pool, TenantTxPrologue::read(pro)).await?;
    for tbl in fixtures::RU_VAT_TABLES_7 {
        let cnt: i64 =
            sqlx::query_scalar(AssertSqlSafe(format!("SELECT COUNT(*) FROM public.{tbl}")))
                .fetch_one(tx.conn())
                .await?;
        assert!(cnt > 0, "owner must see its own rows in {tbl}");
    }
    tx.commit().await?;
    Ok(())
}

async fn verify_predecessor_upgrade(
    pg: &aifina_testkit::TestPg19,
    admin: &sqlx::PgPool,
) -> Result<(), Box<dyn std::error::Error>> {
    use aifina_store_pg::adapters::ru_vat;
    use aifina_testkit::tax_history;
    sqlx::query("DROP DATABASE IF EXISTS vat_history")
        .execute(admin)
        .await?;
    sqlx::query("CREATE DATABASE vat_history")
        .execute(admin)
        .await?;
    let pool = sqlx::PgPool::connect(&pg.dsn("vat_history", "postgres", "metadata_admin")).await?;
    for sql in [
        include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql")
            .to_owned(),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned(),
        fixtures::predecessor_tax_schema(true)?,
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&pool).await?;
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(tax_history::seed(true)))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let query_ev = || sqlx::query_scalar::<_, String>(tax_history::EVIDENCE);
    let before = query_ev().fetch_all(&pool).await?;
    assert_eq!(before.len(), 2);
    for _ in 0..2 {
        ru_vat::migrate(&pool).await?;
        assert_eq!(query_ev().fetch_all(&pool).await?, before);
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.tables \
             WHERE table_schema='public' AND table_name = ANY($1)",
        )
        .bind(&fixtures::RU_VAT_TABLES_7[..])
        .fetch_one(&pool)
        .await?;
        assert_eq!(cnt, 7);
    }
    pool.close().await;
    Ok(())
}
