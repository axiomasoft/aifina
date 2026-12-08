//! Signed release and immutable posting evidence survive a runtime pool restart under FORCE RLS.
#[path = "../../aifina-testkit/tests/support/tax_guards.rs"]
mod tax_guards;
use aifina_core::{PrefixedUlid, TenantCtx};
use aifina_testkit::{
    TestPg19,
    document_scenario::Call,
    tax_bundle::{catalog_sql, release},
    tax_scenario,
};
use sqlx::{AssertSqlSafe, Row};
use std::sync::OnceLock;
#[path = "../../aifina-store-pg/tests/support/metadata_database.rs"]
mod database;
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "tax_pg_restart/access.rs"]
mod access;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
const DB: &str = "tax_restart";

async fn license(conn: &mut sqlx::PgConnection, c: &TenantCtx) -> Result<(), String> {
    let env =
        aifina_testkit::license::signed_license(&ed25519_dalek::SigningKey::from_bytes(&[1; 32]))?;
    let env: serde_json::Value = serde_json::from_str(&env).map_err(|e| e.to_string())?;
    let env = aifina_core::canonicalize_jcs_string(&env["envelope"]).map_err(|e| e.to_string())?;
    let scope = format!("scope:{}", c.org_id);
    let id = PrefixedUlid::generate("lic").map_err(|e| e.to_string())?;
    let bind = PrefixedUlid::generate("lob").map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO lic_state(id,created_at,verification_state,updated_at,scope_key,account_id,envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state) VALUES($1,1000,'VERIFIED_ACTIVE',1000,$2,$3,1,$4,$5,'VALID')").bind(id.as_str()).bind(&scope).bind(c.tenant_id.as_str()).bind("c".repeat(64)).bind(&env).execute(&mut *conn).await.map_err(|e|e.to_string())?;
    sqlx::query("INSERT INTO lic_scope_state(scope_key,lic_state_id,account_id,last_accepted_envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state,updated_at) VALUES($1,$2,$3,1,$4,$5,'VALID',1000)").bind(&scope).bind(id.as_str()).bind(c.tenant_id.as_str()).bind("c".repeat(64)).bind(&env).execute(&mut *conn).await.map_err(|e|e.to_string())?;
    sqlx::query("INSERT INTO lic_org_scope_binding(id,org_id,scope_key,account_id,updated_at) VALUES($1,$2,$3,$4,1000)").bind(bind.as_str()).bind(c.org_id.as_str()).bind(scope).bind(c.tenant_id.as_str()).execute(&mut *conn).await.map_err(|e|e.to_string())?;
    Ok(())
}
#[tokio::test]
async fn persisted_tax_receipts_and_storno() -> Result<(), String> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("tax", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let mut c = ctx();
    c.active_role_id = "chief_accountant".into();
    let mut publisher = c.clone();
    publisher.active_role_id = "org_admin".into();
    let admin = initialize(pg, &[&c]).await?;
    upgrade(pg, &admin).await.map_err(|e| e.to_string())?;
    let mut seed = admin.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed)
        .await
        .map_err(|e| e.to_string())?;
    license(&mut seed, &c).await?;
    let at = jiff::Timestamp::now().as_second();
    let future = aifina_testkit::tax_bundle::dated_release(at, 3, 201, "2026-03-08", 2)?;
    let newer = release(at, 4, 101)?;
    let (valid, bad) = (release(at, 1, 101)?, release(at, 2, 102)?);
    sqlx::raw_sql(AssertSqlSafe(catalog_sql(
        &c.org_id,
        &[&valid, &bad, &future, &newer],
    )?))
    .execute(&mut *seed)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(tax_scenario::failure_trigger(true)))
        .execute(&mut *seed)
        .await
        .map_err(|e| e.to_string())?;
    seed.commit().await.map_err(|e| e.to_string())?;
    let (pool, bus, reads) = open(pg, &[&c]).await?;
    let evidence = tax_scenario::exercise(
        async |call: Call| {
            command(
                &bus,
                if call.key == "tax.install_pack" {
                    &publisher
                } else {
                    &c
                },
                call,
            )
            .await
        },
        async |k: &str, v: serde_json::Value| query(&reads, &c, k, v).await,
        &valid,
        &bad,
    )
    .await?;
    let mut outsider = c.clone();
    outsider.tenant_id = aifina_core::TenantId::generate();
    let denial = command(&bus, &outsider, evidence.commit.clone()).await;
    assert!(
        matches!(denial,Err(ref message) if message.contains("aifina.authz.access_denied")),
        "{denial:?}"
    );
    let (http_pool, app) = authenticated_http::open_http_host(
        pg,
        DB,
        &c,
        placement,
        None,
        &[
            ("chief-session", "chief_accountant"),
            ("viewer-session", "owner"),
        ],
    )
    .await?;
    let path = "/api/v1/metadata/commands/tax.compile_return";
    let body =
        serde_json::json!({"filingUnitId":evidence.unit,"period":"2026-03","formCode":"critical"});
    let denied = authenticated_http::http_post_as(
        &app,
        "viewer-session",
        path,
        "http-tax-deny-00001",
        &body,
    )
    .await?;
    assert_eq!(denied.0, axum::http::StatusCode::FORBIDDEN);
    for _ in 0..2 {
        let response = authenticated_http::http_post_as(
            &app,
            "chief-session",
            path,
            "http-tax-control-00001",
            &body,
        )
        .await?;
        assert_eq!(
            response.0,
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            String::from_utf8_lossy(&response.2)
        );
        let problem: serde_json::Value =
            serde_json::from_slice(&response.2).map_err(|e| e.to_string())?;
        assert_eq!(problem["code"], "aifina.tax.ks_critical_refusal");
    }
    drop(app);
    http_pool.close().await;
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, reads) = open(pg, &[&c]).await?;
    let competing_post = Call::new("tax.commit", "filing-race", evidence.commit.body.clone());
    access::seal(&pool, &c, command(&bus, &c, competing_post))
        .await
        .map_err(|e| e.to_string())?;
    command(&bus, &c, evidence.late_correction()).await?;
    access::verify(&admin, &c)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        command(&bus, &c, evidence.replay_return()).await?.0,
        evidence.snapshot
    );
    assert_eq!(
        command(&bus, &c, evidence.commit.clone()).await?,
        (evidence.event.clone(), true)
    );
    tax_scenario::refused(
        &mut async |call| command(&bus, &publisher, call).await,
        evidence.refused.clone(),
    )
    .await?;
    let audit = sqlx::query(tax_scenario::AUDIT)
        .fetch_one(&admin)
        .await
        .map_err(|e| e.to_string())?;
    for (field, expected) in [
        ("active", 1),
        ("rules", 1),
        ("refused", 1),
        ("events", 3),
        ("tags", 3),
    ] {
        assert_eq!(
            audit.try_get::<i64, _>(field).map_err(|e| e.to_string())?,
            expected
        );
    }
    let balance: Option<String> =
        sqlx::query_scalar("SELECT CAST(SUM(sign*tax_amount_minor) AS TEXT) FROM tax_ledger_entry")
            .fetch_one(&admin)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(balance.as_deref(), Some("0"));
    tax_scenario::future_amendment(
        &evidence,
        &future,
        async |call: Call| {
            command(
                &bus,
                if call.key == "tax.install_pack" {
                    &publisher
                } else {
                    &c
                },
                call,
            )
            .await
        },
        async |key: &str, v: serde_json::Value| query(&reads, &c, key, v).await,
    )
    .await?;
    let (envelope, digest) =
        tax_scenario::expired_entitlement(&ed25519_dalek::SigningKey::from_bytes(&[1; 32]))?;
    sqlx::query("UPDATE lic_scope_state SET last_accepted_envelope_seq=2,signed_envelope_jcs=$1,payload_sha256=$2 WHERE scope_key IN (SELECT scope_key FROM lic_org_scope_binding WHERE org_id=$3)").bind(envelope).bind(digest).bind(c.org_id.as_str()).execute(&admin).await.map_err(|e|e.to_string())?;
    let snapshot = tax_scenario::expired(
        &evidence,
        &newer,
        async |call: Call| {
            command(
                &bus,
                if call.key == "tax.install_pack" {
                    &publisher
                } else {
                    &c
                },
                call,
            )
            .await
        },
        async |key: &str, v: serde_json::Value| query(&reads, &c, key, v).await,
    )
    .await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT exported_stale_pack FROM tax_return_snapshot WHERE id=$1"
        )
        .bind(snapshot)
        .fetch_one(&admin)
        .await
        .map_err(|e| e.to_string())?
    );
    pool.close().await;
    admin.close().await;
    Ok(())
}

async fn upgrade(pg: &TestPg19, admin: &sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> {
    use aifina_store_pg::{PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, adapters::tax};
    use aifina_testkit::tax_history;
    sqlx::query("CREATE DATABASE tax_history")
        .execute(admin)
        .await?;
    let pool = sqlx::PgPool::connect(&pg.dsn("tax_history", "postgres", "metadata_admin")).await?;
    sqlx::raw_sql(include_str!(
        "../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&pool)
    .await?;
    sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
        .execute(&pool)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(tax_history::schema(true)?))
        .execute(&pool)
        .await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role=replica")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(tax_history::seed(true)))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let query = || sqlx::query_scalar::<_, String>(tax_history::EVIDENCE);
    let old = query().fetch_all(&pool).await?;
    assert_eq!(old.len(), 2);
    for _ in 0..2 {
        tax::migrate(&pool).await?;
        assert_eq!(query().fetch_all(&pool).await?, old);
        let guards: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_trigger WHERE (tgrelid='public.tax_rule'::regclass AND tgname='trg_tax_rule_insert_admission') OR (tgrelid='public.tax_event'::regclass AND tgname='trg_tax_event_cdc_capture')")
            .fetch_one(&pool).await?;
        assert_eq!(guards, 2);
    }
    pool.close().await;
    Ok(())
}
