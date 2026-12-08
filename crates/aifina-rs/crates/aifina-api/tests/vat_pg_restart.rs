//! PostgreSQL 19 RU VAT 2026 authenticated HTTP restart, RBAC/OpenAPI, Paired FORCE RLS,
//! independent tenant discriminator, lock-order, concurrency race, and frozen P4.1 upgrade E2E.

use std::sync::OnceLock;

use aifina_api::openapi::RuVatOpenApi;
use aifina_core::{ActorId, OrgId, TaxId, TenantCtx, TenantId};
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue,
};
use aifina_testkit::document_scenario::Call;
use aifina_testkit::vat_scenario::{self, books, fixtures};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use utoipa::OpenApi;

#[path = "../../aifina-store-pg/tests/support/metadata_database.rs"]
mod database;
#[expect(dead_code, reason = "shared journal_host test fixtures")]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/vat_http.rs"]
mod vat_http;

use journal_host::{ctx, initialize, placement};
use vat_http::{TestRes, http_cmd, http_post, http_view, open_http, seed_license, sess_for};

const DB: &str = "vat_restart";

#[tokio::test]
async fn ru_vat_pg_restart_http_rbac_rls_concurrency_and_upgrade() -> TestRes {
    static INSTANCE: OnceLock<Result<aifina_testkit::TestPg19, String>> = OnceLock::new();
    let pg = INSTANCE
        .get_or_init(|| aifina_testkit::TestPg19::start("vat", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;

    let oa = serde_json::to_value(RuVatOpenApi::openapi())?;
    assert!(oa["paths"]["/api/v1/metadata/commands/ru.vat.{operation}"]["post"].is_object());
    assert!(oa["paths"]["/api/v1/metadata/views/ru.vat.{view}"]["get"].is_object());

    let mut c = ctx();
    c.active_role_id = "chief_accountant".into();
    let (mut sib, mut ft) = (c.clone(), c.clone());
    (sib.org_id, sib.actor_id) = (OrgId::generate(), ActorId::generate());
    (ft.tenant_id, ft.actor_id) = (TenantId::generate(), ActorId::generate());

    let admin = initialize(pg, &[&c, &sib]).await?;
    verify_predecessor_upgrade(pg, &admin).await?;

    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let mut seed = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed)
        .await?;
    seed_license(&mut seed, &c.tenant_id, &[&c.org_id, &sib.org_id]).await?;
    sqlx::query("UPDATE core_organization SET country_jurisdiction_id='RU',functional_currency='RUB',settings='{}' WHERE id=$1")
        .bind(sib.org_id.as_str()).execute(&mut *seed).await?;
    sqlx::raw_sql(AssertSqlSafe(fixtures::seed_ru_vat_sql(
        &c.org_id, &rel, true,
    )?))
    .execute(&mut *seed)
    .await?;
    sqlx::raw_sql(fixtures::rollback_injection_trigger_sql(true))
        .execute(&mut *seed)
        .await?;
    seed.commit().await?;

    let sessions = [
        ("chief-sess", &c, "chief_accountant"),
        ("admin-sess", &c, "org_admin"),
        ("owner-sess", &c, "owner"),
        ("sib-chief", &sib, "chief_accountant"),
        ("sib-admin", &sib, "org_admin"),
        ("ft-sess", &ft, "chief_accountant"),
    ];
    let (hp1, app1) = open_http(pg, DB, placement, &[&c, &sib], &sessions).await?;
    let ev = vat_scenario::exercise(
        async |call: Call| http_cmd(&app1, sess_for(call.key), call).await,
        async |k: &str, v: Value| http_view(&app1, "chief-sess", k, v).await,
        &rel,
    )
    .await?;
    let deny = http_post(
        &app1,
        "owner-sess",
        "ru.vat.sales_book.record",
        "http-rbac-deny-01",
        &json!({}),
    )
    .await?;
    assert_eq!(deny.0, StatusCode::FORBIDDEN);
    drop(app1);
    hp1.close().await;

    let (hp2, app2) = open_http(pg, DB, placement, &[&c, &sib], &sessions).await?;
    vat_scenario::verify_after_restart(
        async |k: &str, v: Value| http_view(&app2, "chief-sess", k, v).await,
        &ev,
    )
    .await?;
    assert_eq!(
        http_cmd(&app2, "chief-sess", ev.replay_advance_call.clone()).await?,
        (ev.replay_advance_id.clone(), true)
    );

    // Concurrent cap race over HTTP: 2x 700,000 against 1,100,000 remaining cap in open 2026-Q3.
    let (fu, inv) = (&ev.filing_unit_id, &ev.partial_cap_invoice_id);
    let race = |k| {
        books::claim_ex(
            k,
            fu,
            inv,
            "2026-Q3",
            700_000,
            json!({"claimDate": "2026-07-15"}),
        )
    };
    let (r1, r2) = futures_util::future::join(
        http_cmd(&app2, "chief-sess", race("pg-race-1")),
        http_cmd(&app2, "chief-sess", race("pg-race-2")),
    )
    .await;
    let (ok_n, cap_n) = [&r1, &r2].iter().fold((0_u8, 0_u8), |(o, e), r| match r {
        Ok(_) => (o + 1, e),
        Err(s) if s.contains("aifina.tax.vat_deduction_cap_exceeded") => (o, e + 1),
        Err(s) => panic!("unexpected race error: {s}"),
    });
    assert_eq!((ok_n, cap_n), (1, 1));
    assert_eq!(
        http_view(
            &app2,
            "chief-sess",
            "ru.vat.deduction_cap",
            json!({"vatInvoiceId": inv})
        )
        .await?["rows"][0]["cumDeducted"]["minor"],
        "1800000"
    );

    let mut ltx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *ltx)
        .await?;
    for (f, p) in [
        (fu.as_str(), "2026-Q2"),
        (ev.filing_unit_2_id.as_str(), "2026-Q4"),
    ] {
        sqlx::raw_sql(AssertSqlSafe(fixtures::seal_vat_period_lock_sql(
            c.org_id.as_str(),
            f,
            p,
        )))
        .execute(&mut *ltx)
        .await?;
    }
    ltx.commit().await?;

    books::verify_locked_precedence(
        &async |call| http_cmd(&app2, "chief-sess", call).await,
        &ev,
        "pg-lk",
    )
    .await?;
    let pb_before =
        http_view(&app2, "chief-sess", "ru.vat.purchase_book", json!({})).await?["rows"]
            .as_array()
            .map(Vec::len);
    books::verify_sibling_isolation(
        &async |call: Call| {
            let t = if call.key == "tax.install_pack" {
                "sib-admin"
            } else {
                "sib-chief"
            };
            http_cmd(&app2, t, call).await
        },
        async |k, v| http_view(&app2, "sib-chief", k, v).await,
        &rel,
        inv,
        "pg-sib",
    )
    .await?;
    assert_eq!(
        http_view(
            &app2,
            "chief-sess",
            "ru.vat.deduction_cap",
            json!({"vatInvoiceId": inv})
        )
        .await?["rows"][0]["cumDeducted"]["minor"],
        "1800000"
    );
    assert_eq!(
        http_view(&app2, "chief-sess", "ru.vat.purchase_book", json!({})).await?["rows"]
            .as_array()
            .map(Vec::len),
        pb_before
    );

    // Independent PG tenant discriminator: (tenant_B, owner.org_id) -> 403 on read & write.
    let ft_r = http_view(&app2, "ft-sess", "ru.vat.invoice", json!({})).await;
    assert!(
        matches!(ft_r, Err(ref e) if e.starts_with("403 ") && e.contains("aifina.authz.access_denied")),
        "got {ft_r:?}"
    );
    let ft_w = http_cmd(
        &app2,
        "ft-sess",
        books::claim_ex(
            "ft-deny",
            fu,
            inv,
            "2026-Q3",
            100_000,
            json!({"claimDate": "2026-07-15"}),
        ),
    )
    .await;
    assert!(
        matches!(ft_w, Err(ref e) if e.starts_with("403 ") && e.contains("aifina.authz.access_denied")),
        "got {ft_w:?}"
    );

    verify_rls_and_db_isolation(&admin, &hp2, &c, &sib, inv).await?;
    drop(app2);
    hp2.close().await;
    admin.close().await;
    Ok(())
}

async fn verify_rls_and_db_isolation(
    admin: &PgPool,
    app_pool: &PgPool,
    owner: &TenantCtx,
    sib: &TenantCtx,
    owner_inv: &str,
) -> TestRes {
    for tbl in fixtures::RU_VAT_TABLES_7 {
        let force: bool = sqlx::query_scalar("SELECT relforcerowsecurity FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relname=$1").bind(tbl).fetch_one(admin).await?;
        let pols: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pg_policies WHERE schemaname='public' AND tablename=$1 AND 'axioma_app'=ANY(roles)").bind(tbl).fetch_one(admin).await?;
        assert!(force && pols >= 2, "{tbl}: force={force} pols={pols}");
    }
    for target_org in [sib.org_id.as_str(), owner.org_id.as_str()] {
        let pro = TenantPrologueCtx::from_tenant_ctx(sib, 1, "*", false, false)?;
        let mut tx = TenantTx::begin(app_pool, TenantTxPrologue::write(pro)).await?;
        let ins = sqlx::query("INSERT INTO public.ru_vat_deduction_cap(id,org_id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,window_expires_on,no_partial_split,updated_at_ms) VALUES($1,$2,$3,'RUB',100,0,'2029-03-31',FALSE,1000)")
            .bind(TaxId::generate().as_str()).bind(target_org).bind(owner_inv).execute(tx.conn()).await;
        assert!(ins.is_err());
        let _ = tx.rollback().await;
    }
    let pro = TenantPrologueCtx::from_tenant_ctx(owner, 1, "*", false, false)?;
    let mut tx = TenantTx::begin(app_pool, TenantTxPrologue::read(pro)).await?;
    for tbl in fixtures::RU_VAT_TABLES_7 {
        let cnt: i64 =
            sqlx::query_scalar(AssertSqlSafe(format!("SELECT COUNT(*) FROM public.{tbl}")))
                .fetch_one(tx.conn())
                .await?;
        assert!(cnt > 0, "owner missing rows in {tbl}");
    }
    tx.commit().await?;
    Ok(())
}

async fn verify_predecessor_upgrade(pg: &aifina_testkit::TestPg19, admin: &PgPool) -> TestRes {
    use aifina_store_pg::adapters::ru_vat;
    use aifina_testkit::tax_history;
    sqlx::query("DROP DATABASE IF EXISTS vat_history")
        .execute(admin)
        .await?;
    sqlx::query("CREATE DATABASE vat_history")
        .execute(admin)
        .await?;
    let dsn = pg.dsn("vat_history", "postgres", "metadata_admin");
    let pool = PgPool::connect(&dsn).await?;
    for sql in [
        include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql")
            .to_owned(),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned(),
        fixtures::predecessor_p41_schema(true)?.0,
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL.to_owned(),
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL.to_owned(),
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&pool).await?;
    }
    let p41_ten = "ten_01J00000000000000000000001";
    database::seed_pg_org_and_accounts(&pool, p41_ten, fixtures::P41_ORG_ID, 1, "ACTIVE", false)
        .await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(tax_history::seed(true)))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(fixtures::seed_p41_tax_event_history_sql(
        true,
    )))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let b_gl = sqlx::query_scalar::<_, String>(tax_history::EVIDENCE)
        .fetch_all(&pool)
        .await?;
    let b_p41 = sqlx::query_scalar::<_, String>(fixtures::P41_TAX_EVIDENCE)
        .fetch_all(&pool)
        .await?;
    assert_eq!((b_gl.len(), b_p41.len()), (2, 1));
    ru_vat::migrate(&pool).await?;
    ru_vat::migrate(&pool).await?;
    pool.close().await;

    let pool2 = PgPool::connect(&dsn).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>(tax_history::EVIDENCE)
            .fetch_all(&pool2)
            .await?,
        b_gl
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(fixtures::P41_TAX_EVIDENCE)
            .fetch_all(&pool2)
            .await?,
        b_p41
    );
    let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM information_schema.tables WHERE table_schema='public' AND table_name = ANY($1)").bind(&fixtures::RU_VAT_TABLES_7[..]).fetch_one(&pool2).await?;
    assert_eq!(cnt, 7);
    let mut hc = ctx();
    (hc.tenant_id, hc.org_id) = (
        TenantId::parse(p41_ten)?,
        OrgId::parse(fixtures::P41_ORG_ID)?,
    );
    let app_hist =
        PgPool::connect(&pg.dsn("vat_history", "aifina_runtime", "metadata_runtime")).await?;
    let mut htx = TenantTx::begin(
        &app_hist,
        TenantTxPrologue::write(TenantPrologueCtx::from_tenant_ctx(
            &hc, 1, "*", false, false,
        )?),
    )
    .await?;
    sqlx::query("INSERT INTO public.ru_vat_invoice(id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,counterparty_id,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,line_5b_advance_sf_jcs,currency_code,net_minor,vat_minor,gross_minor,no_partial_split,created_at_ms) VALUES($1,$2,$3,'ISSUED','SHIPMENT_UPD1','P41-MIG-1','2025-12-20',0,$4,'[]','[]','[]','RUB',1000000,200000,1200000,FALSE,2000)")
        .bind(TaxId::generate().as_str()).bind(fixtures::P41_ORG_ID).bind(fixtures::P41_EVENT_ID).bind(fixtures::P41_PARTY_ID).execute(htx.conn()).await?;
    htx.commit().await?;
    app_hist.close().await;
    pool2.close().await;
    Ok(())
}
