//! Upgrade a populated tax installation, close through both licensed hosts, then
//! replay committed work and deliver the pending bank event after a cold reopen.
#![forbid(unsafe_code)]

pub mod support;
use support::metadata_database as database;
#[expect(
    dead_code,
    reason = "TestDatabases supplies the server and pool instead of the API fixture"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/pg_databases.rs"]
mod pg_databases;
#[macro_use]
#[path = "../../aifina-client-bridge/tests/support/journal_host.rs"]
mod native;
#[path = "ru_regimes_dual_db_parity/evidence.rs"]
mod evidence;
#[path = "ru_regimes_dual_db_parity/scenario.rs"]
mod scenario;
#[path = "ru_regimes_dual_db_parity/sqlite.rs"]
mod sqlite;

use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TaxId, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgSemanticQuery, TenantPrologueCtx, TenantTx,
    TenantTxPrologue,
    adapters::ru_regimes::{self, PgAusnOutboxRelay},
};
use aifina_testkit::{
    document_scenario::Call,
    month_close_fixtures::{seed_month_close_tax_pack_sql, seed_weekday_production_calendar_sql},
    tax_bundle::Release,
    vat_scenario::fixtures,
};
use pg_databases::TestDatabases;
use scenario::{Client, Failure, Receipt, Records};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DB: &str = "regimes_restart";
const PASSWORD: &str = "StoreTesting#2026!";
// The VAT fixture changes the organization's currency before it seeds the catalog.
const CURRENCY: &str = "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,
    rounding_mode_amount,rounding_mode_price,created_at)
    VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1)
    ON CONFLICT(code) DO NOTHING;";
const PREDECESSOR: &str = "DROP TABLE ru_tax_loss_pool;
    DROP TABLE ru_ausn_monthly_settlement; DROP TABLE ru_patent_registry;";

fn seed(org: &OrgId, release: &Release, postgres: bool) -> TestResult<String> {
    Ok(format!("{}{}{}INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
        VALUES('{org}','RSBU','2026-06','OPEN',7,'usr_01J00000000000000000000001',1000);",
        seed_weekday_production_calendar_sql("RU",2026)?, fixtures::seed_ru_vat_sql(org,release,postgres)?,
        seed_month_close_tax_pack_sql()))
}

// No onboarding presets for these two regimes in the bundled release. Use the
// installed pack and tenant of the provisioned unit, never seed any 0015 rows.
fn additional_units(org: &OrgId) -> String {
    let mut sql = String::new();
    for (unit, code, cadence) in [
        (scenario::AUSN, "ru_ausn", "MONTHLY"),
        (scenario::PSN, "ru_psn", "ANNUAL"),
    ] {
        let regime = TaxId::generate();
        sql.push_str(&format!("
        INSERT INTO tax_regime(id,org_id,created_at,code,name_i18n,payer_kinds,compatible_with,
            jurisdiction_id,pack_install_id,name,tax_family,accounting_basis,deduction_mode,
            filing_cadence,valid_from,recorded_at_ms,config_json)
        SELECT '{regime}',org_id,1000,'{code}','{{}}','[]','[]',jurisdiction_id,id,'{code}',
            'TURNOVER_SIMPLIFIED','CASH','NO_CREDIT','{cadence}','2026-01-01',1000,'{{}}'
        FROM tax_pack_install WHERE org_id='{org}' AND status='ACTIVE' AND pack_code='pack.ru.vat.2026';
        INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,
            reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref)
        SELECT '{unit}',tenant_id,org_id,jurisdiction_id,'{regime}','RUB',2,'2026-01-01',1000,'rsbu_94n'
        FROM tax_pack_install WHERE org_id='{org}' AND status='ACTIVE' AND pack_code='pack.ru.vat.2026';"));
    }
    sql
}

async fn fixture_sql(pool: &PgPool, c: &TenantCtx, sql: String) -> TestResult {
    let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut tx = TenantTx::begin(pool, TenantTxPrologue::write(p)).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}

async fn pg_evidence(
    pool: &PgPool,
    c: &TenantCtx,
    r: &Records,
    status: &str,
) -> TestResult<String> {
    let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut tx = TenantTx::begin(pool, TenantTxPrologue::read(p)).await?;
    let org = c.org_id.as_str();
    let active: bool = sqlx::query_scalar(
        "SELECT current_setting('server_version_num')::int/10000=19
      AND current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','USAGE')
      AND count(*)=3 AND bool_and(relforcerowsecurity AND row_security_active(oid))
      FROM pg_class WHERE relnamespace='public'::regnamespace AND relname=ANY($1)",
    )
    .bind(&evidence::TABLES[..])
    .fetch_one(tx.conn())
    .await?;
    assert!(active);
    for (sql, expected) in evidence::BALANCES {
        let rows: Vec<String> = sqlx::query_scalar(sql)
            .bind(org)
            .fetch_all(tx.conn())
            .await?;
        assert_eq!(rows, expected, "PG {sql}");
    }
    let id: String = sqlx::query_scalar(
        "SELECT result_json::jsonb->>'outboxEventId' FROM cmd_receipt
        WHERE org_id=$1 AND id=$2 AND status='COMPLETED' AND status_code=201",
    )
    .bind(org)
    .bind(&r.markup.id)
    .fetch_one(tx.conn())
    .await?;
    let events = sqlx::query_as(evidence::EVENTS)
        .bind(org)
        .fetch_all(tx.conn())
        .await?;
    evidence::check_event(r, events, &id, status)?;
    tx.commit().await?;
    Ok(id)
}

async fn dispatch(bus: &PgCommandBus, c: &TenantCtx, call: Call) -> Result<Receipt, Failure> {
    let mut actor = c.clone();
    if call.key == "tax.install_pack" {
        actor.active_role_id = "org_admin".into();
    }
    let receipt = bus
        .dispatch(
            &actor,
            CommandEnvelope {
                command_key: call.key.into(),
                idempotency_key: call.idempotency,
                payload: call.body,
            },
        )
        .await
        .map_err(|e| Failure(e.status, e.code, e.detail))?;
    let data = &receipt.data;
    let aggregate = data
        .get("closeRunId")
        .or_else(|| data.get("aggregateId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok(Receipt {
        id: receipt.cmd_receipt_id.to_string(),
        aggregate,
        replay: receipt.idempotency_replayed,
    })
}

#[tokio::test]
async fn upgraded_books_survive_reopen_and_deliver_committed_markup_once() -> TestResult {
    let (root, dir, seal, org, init) = native::initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let path = root.path().join("store");
    let owner = TenantCtx {
        org_id: org.clone(),
        ..journal_host::ctx()
    };
    let cluster = TestDatabases::create("regimes", DB, None, async |pool| {
        database::apply_dp_ddl(pool).await
    })
    .await?;
    let admin = cluster.superuser(cluster.src_db).await?;
    database::seed_pg_org_and_accounts(
        &admin,
        owner.tenant_id.as_str(),
        org.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    sqlx::raw_sql(CURRENCY).execute(&admin).await?;
    fixture_sql(&admin, &owner, seed(&org, &release, true)?).await?;
    sqlite::seed(&path, &org, &release).await?;
    let mut step = Step::Install;
    loop {
        let pool = PgPool::connect(&cluster.dsn(DB, "aifina_runtime", "aifina_rt_pw")).await?;
        let router = journal_host::placement(&pool, &[&owner]);
        let admission = Arc::new(PerOrgTokenBucket::new());
        let bus = licensed_bus::licensed_bus(
            PgCommandBus::new(router.clone(), admission.clone()),
            router.clone(),
        )?;
        let reads = PgSemanticQuery::new(router.clone());
        let pg = Client {
            write: async |call: Call| dispatch(&bus, &owner, call).await,
            read: async |key: &str, v: Value| journal_host::query(&reads, &owner, key, v).await,
        };
        let core = open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await?;
        let local = Client {
            write: async |call: Call| {
                let cmd =
                    native::envelope(&org, call).map_err(|e| Failure(0, "fixture".into(), e))?;
                let r = dispatch_command(&core, cmd)
                    .await
                    .map_err(|e| Failure(e.status, e.code, e.detail))?;
                Ok(Receipt {
                    id: r.cmd_receipt_id,
                    aggregate: r.aggregate_id,
                    replay: r.idempotency_replayed,
                })
            },
            read: callbacks!(query, core),
        };
        let shutdown = async || -> TestResult {
            shutdown_graceful(&core, 5000).await?;
            pool.close().await;
            Ok(())
        };
        step = match step {
            Step::Install => {
                licensed_bus::activate_license(&bus, &owner, 1).await?;
                let pg_unit = pg.prepare(&release.request).await?;
                let local_unit = local.prepare(&release.request).await?;
                shutdown().await?;
                fixture_sql(&admin, &owner, additional_units(&org)).await?;
                sqlx::raw_sql(PREDECESSOR).execute(&admin).await?;
                ru_regimes::migrate(&admin).await?;
                ru_regimes::migrate(&admin).await?;
                sqlite::upgrade(&path, &org).await?;
                Step::Post {
                    pg_unit,
                    local_unit,
                }
            }
            Step::Post {
                pg_unit,
                local_unit,
            } => {
                let pg_rows = pg.exercise(&org, pg_unit).await?;
                let local_rows = local.exercise(&org, local_unit).await?;
                let pg_event = pg_evidence(&pool, &owner, &pg_rows, "PENDING").await?;
                shutdown().await?;
                ru_regimes::migrate(&admin).await?;
                admin.close().await;
                let local_event = sqlite::inspect(&path, &org, &local_rows, false).await?;
                Step::Restart(Box::new(Committed {
                    pg_rows,
                    local_rows,
                    pg_event,
                    local_event,
                }))
            }
            Step::Restart(saved) => {
                pg.restart(&org, &saved.pg_rows).await?;
                local.restart(&org, &saved.local_rows).await?;
                let check =
                    async |status: &str| pg_evidence(&pool, &owner, &saved.pg_rows, status).await;
                assert_eq!(check("PENDING").await?, saved.pg_event);
                let mut outbox = PgAusnOutboxRelay::new(&router, &admission, &owner);
                evidence::relay(&mut outbox, &org, &saved.pg_rows, &saved.pg_event).await?;
                assert_eq!(check("SENT").await?, saved.pg_event);
                shutdown().await?;
                assert_eq!(
                    sqlite::inspect(&path, &org, &saved.local_rows, true).await?,
                    saved.local_event
                );
                return Ok(());
            }
        };
    }
}

enum Step {
    Install,
    Post { pg_unit: String, local_unit: String },
    Restart(Box<Committed>),
}

struct Committed {
    pg_rows: Records,
    local_rows: Records,
    pg_event: String,
    local_event: String,
}
