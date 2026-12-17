//! PostgreSQL 19 RU VAT 2026 authenticated HTTP restart, RBAC/OpenAPI, Paired FORCE RLS,
//! independent tenant discriminator, lock-order, concurrency race, and frozen P4.1 upgrade E2E.

#[path = "support/seat.rs"]
mod seat;
#[path = "support/seat_client.rs"]
mod seat_client;
use std::sync::OnceLock;

use aifina_api::openapi::RuVatOpenApi;
use aifina_core::{ActorId, OrgId, TaxId, TenantCtx, TenantId};
use aifina_store_pg::{PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue};
use aifina_testkit::document_scenario::Call;
use aifina_testkit::vat_scenario::{self, books, fixtures};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use utoipa::OpenApi;

use aifina_store_pg::metadata_database as database;
#[expect(dead_code, reason = "shared journal_host test fixtures")]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
use seat_client::license as licensed_bus;
#[path = "support/vat_http.rs"]
mod vat_http;
#[path = "support/vat_rollback.rs"]
mod vat_rollback;

#[path = "vat_pg_restart/upgrade.rs"]
mod upgrade;
use upgrade::reopen_predecessor_upgrade;

#[path = "vat_pg_restart/online_transfer.rs"]
mod online_transfer;

use journal_host::{ctx, initialize, placement};
use vat_http::{TestRes, http_cmd, http_post, http_view, open_http, sess_for};

const DB: &str = "vat_restart";
const HISTORY_DB: &str = "vat_history";

/// Same worker stack as examples/contract_fuzz_host.rs (the server sizes its workers with
/// OS_WORKER_STACK_BYTES): in debug builds the HTTP -> PgCommandBus -> tax pack install chain
/// is ~2 MiB of poll frames on its own, so boxing more futures cannot fit Tokio's default test
/// thread; the scenario runs on a thread sized like a production worker instead.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

#[test]
fn ru_vat_pg_restart_http_rbac_rls_concurrency_and_upgrade() -> TestRes {
    std::thread::Builder::new()
        .stack_size(WORKER_STACK_BYTES)
        .spawn(|| -> Result<(), String> {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?
                .block_on(restart_rbac_rls_concurrency_and_upgrade())
                .map_err(|e| e.to_string())
        })?
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
    Ok(())
}

async fn restart_rbac_rls_concurrency_and_upgrade() -> TestRes {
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

    let fresh = initialize(pg, &[&c]).await?;
    upgrade::check_purchase_lookup_indexes(&fresh).await?;
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM pg_constraint WHERE conrelid='public.tax_vat_170_proportion_snap'::regclass
         AND conname='vat_170_elected_barrier' AND convalidated)"
    ).fetch_one(&fresh).await?);
    let owner = TenantPrologueCtx::from_tenant_ctx(&c, 1, "*", false, false)?;
    let mut fresh_write = TenantTx::begin(&fresh, TenantTxPrologue::write(owner)).await?;
    sqlx::raw_sql(AssertSqlSafe(vat_scenario::snapshots::fresh_snapshot_sql(
        &c.org_id,
    )))
    .execute(fresh_write.conn())
    .await?;
    fresh_write.rollback().await?;
    sqlx::query("CREATE DATABASE vat_history")
        .execute(&fresh)
        .await?;
    fresh.close().await;
    let admin = reopen_predecessor_upgrade(pg).await?;
    for who in [&c, &sib] {
        database::seed_pg_org_and_accounts(
            &admin,
            who.tenant_id.as_str(),
            who.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }

    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let mut seed = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed)
        .await?;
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
    let migration = online_transfer::capture(pg, &admin, &c).await?;

    let sessions = [
        ("chief-sess", &c, "chief_accountant"),
        ("admin-sess", &c, "org_admin"),
        ("owner-sess", &c, "owner"),
        ("sib-chief", &sib, "chief_accountant"),
        ("sib-admin", &sib, "org_admin"),
        ("ft-sess", &ft, "chief_accountant"),
    ];
    let (hp1, app1, bus) = open_http(pg, HISTORY_DB, placement, &[&c, &sib], &sessions).await?;
    for org in [&c, &sib] {
        licensed_bus::activate_license(bus.as_ref(), org, 1).await?;
    }
    drop(bus);
    // The scenario futures are boxed: inlined into the test future they overflowed the
    // 2 MiB test thread stack that `#[tokio::test]` polls them on in debug builds.
    let ev = Box::pin(vat_scenario::exercise(
        async |call: Call| http_cmd(&app1, sess_for(call.key), call).await,
        async |k: &str, v: Value| http_view(&app1, "chief-sess", k, v).await,
        &rel,
    ))
    .await?;
    vat_rollback::verify(&admin, &app1, &c.org_id, &ev.filing_unit_id).await?;
    let owner = TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?;
    let mut previous = TenantTx::begin(&admin, TenantTxPrologue::write(owner)).await?;
    sqlx::raw_sql(AssertSqlSafe(ev.historic_purchase.registry_sql(&c.org_id)))
        .execute(previous.conn())
        .await?;
    previous.commit().await?;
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

    let (hp2, app2, _) = open_http(pg, HISTORY_DB, placement, &[&c, &sib], &sessions).await?;
    Box::pin(ev.historic_purchase.complete(
        &async |call: Call| http_cmd(&app2, "chief-sess", call).await,
        &mut async |k, v| http_view(&app2, "chief-sess", k, v).await,
    ))
    .await?;
    Box::pin(vat_scenario::verify_after_restart(
        async |k: &str, v: Value| http_view(&app2, "chief-sess", k, v).await,
        &ev,
    ))
    .await?;
    assert_eq!(
        http_cmd(&app2, "chief-sess", ev.replay_advance_call.clone()).await?,
        (ev.replay_advance_id.clone(), true)
    );

    let expected_rates = Box::pin(ev.unallocate_open_advances(
        &async |call| http_cmd(&app2, "chief-sess", call).await,
        &mut async |k, v| http_view(&app2, "chief-sess", k, v).await,
    ))
    .await?;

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
    let (mut ok_n, mut cap_n) = (0_u8, 0_u8);
    for r in [&r1, &r2] {
        match r {
            Ok(_) => ok_n += 1,
            Err(s) if s.contains("aifina.tax.vat_deduction_cap_exceeded") => cap_n += 1,
            Err(s) => return Err(format!("unexpected race error: {s}").into()),
        }
    }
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

    Box::pin(ev.unallocate_filed_advance(
        &async |call| http_cmd(&app2, "chief-sess", call).await,
        &mut async |k, v| http_view(&app2, "chief-sess", k, v).await,
    ))
    .await?;
    let rates = sqlx::query_scalar::<_, String>(vat_scenario::fx_unallocation::INVERSE_RATES)
        .bind(c.org_id.as_str())
        .fetch_all(&admin)
        .await?;
    assert_eq!(rates, expected_rates);
    let rebooked = sqlx::query_scalar::<_, String>(vat_scenario::fx_unallocation::REBOOKED_RATES)
        .bind(c.org_id.as_str())
        .fetch_all(&admin)
        .await?;
    assert_eq!(
        rebooked,
        ["RUB/1437/363", "RUB/3055/635", "USD/-50/-11", "USD/50/11"]
    );

    Box::pin(books::verify_locked_precedence(
        &async |call| http_cmd(&app2, "chief-sess", call).await,
        &ev,
        "pg-lk",
    ))
    .await?;
    let pb_before =
        http_view(&app2, "chief-sess", "ru.vat.purchase_book", json!({})).await?["rows"]
            .as_array()
            .map(Vec::len);
    Box::pin(books::verify_sibling_isolation(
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
        ev.historic_purchase.invoice_id(),
        "pg-sib",
    ))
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
        matches!(ft_r, Err(ref e) if e.starts_with("403 ") && e.contains("axioma.authz.access_denied")),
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
        matches!(ft_w, Err(ref e) if e.starts_with("403 ") && e.contains("SEAT_LEASE_INVALID")),
        "got {ft_w:?}"
    );

    verify_rls_and_db_isolation(&admin, &hp2, &c, &sib, inv).await?;
    online_transfer::verify(&migration, &admin, &c).await?;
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
    for tbl in fixtures::RU_VAT_TABLES {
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
    let closed = sqlx::query_scalar::<_, i64>(vat_scenario::snapshots::UNELECTED_CLOSE_COUNT)
        .bind(owner.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(
        closed, 1,
        "reopened Art. 170 snapshot for the unelected 42,000 ppm close"
    );
    let amounts = sqlx::query_scalar::<_, String>(vat_scenario::foreign_invoice::EVENT_AMOUNTS)
        .bind(owner.org_id.as_str())
        .fetch_all(tx.conn())
        .await?;
    assert_eq!(amounts, vat_scenario::foreign_invoice::EXPECTED_AMOUNTS);
    for tbl in fixtures::RU_VAT_TABLES {
        let cnt: i64 =
            sqlx::query_scalar(AssertSqlSafe(format!("SELECT COUNT(*) FROM public.{tbl}")))
                .fetch_one(tx.conn())
                .await?;
        assert!(cnt > 0, "owner missing rows in {tbl}");
    }
    tx.commit().await?;
    Ok(())
}
