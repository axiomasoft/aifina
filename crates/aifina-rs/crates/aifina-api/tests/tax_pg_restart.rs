//! Signed release and immutable posting evidence survive a runtime pool restart under FORCE RLS.
#[path = "../../aifina-testkit/tests/support/tax_guards.rs"]
mod tax_guards;
use aifina_core::{PrefixedUlid, TenantCtx};
use aifina_testkit::{TestPg19, document_scenario::Call, tax_reconcile::PackSet, tax_scenario};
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
async fn post_code(
    app: &axum::Router,
    sess: &str,
    cmd: &str,
    key: &str,
    body: &serde_json::Value,
) -> Result<(axum::http::StatusCode, String), String> {
    let url = format!("/api/v1/metadata/commands/{cmd}");
    let r = authenticated_http::http_post_as(app, sess, &url, key, body).await?;
    let v: serde_json::Value = serde_json::from_slice(&r.2).unwrap_or_default();
    Ok((r.0, v["code"].as_str().unwrap_or_default().into()))
}

async fn license(conn: &mut sqlx::PgConnection, c: &TenantCtx) -> Result<(), String> {
    let env =
        aifina_testkit::license::signed_license(&ed25519_dalek::SigningKey::from_bytes(&[1; 32]))?;
    let env: serde_json::Value = serde_json::from_str(&env).map_err(|e| e.to_string())?;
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
    let packs = PackSet::build(jiff::Timestamp::now().as_second())?;
    sqlx::raw_sql(AssertSqlSafe(packs.catalog(&c.org_id)?))
        .execute(&mut *seed)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(tax_scenario::failure_trigger(true)))
        .execute(&mut *seed)
        .await
        .map_err(|e| e.to_string())?;
    seed.commit().await.map_err(|e| e.to_string())?;
    let (pool, bus, reads) = open(pg, &[&c]).await?;
    let run = async |b: &_, call: Call| {
        let who = if call.key == "tax.install_pack" {
            &publisher
        } else {
            &c
        };
        command(b, who, call).await
    };
    let evidence = tax_scenario::exercise(
        async |call| run(&bus, call).await,
        async |k: &str, v: serde_json::Value| query(&reads, &c, k, v).await,
        &packs.valid,
        &packs.bad,
    )
    .await?;
    let mut outsider = c.clone();
    outsider.tenant_id = aifina_core::TenantId::generate();
    let denial = command(&bus, &outsider, evidence.commit.clone()).await;
    assert!(matches!(denial, Err(ref m) if m.contains("aifina.authz.access_denied")));
    use axum::http::StatusCode;
    let sess = [
        ("chief-session", "chief_accountant"),
        ("viewer-session", "owner"),
    ];
    let (hp, app) =
        authenticated_http::open_http_host(pg, DB, &c, placement, |bus, _| Ok(bus), &sess, |_| {})
            .await?;
    let body =
        serde_json::json!({"filingUnitId":evidence.unit,"period":"2026-03","formCode":"critical"});
    let denied = post_code(
        &app,
        "viewer-session",
        "tax.compile_return",
        "http-tax-deny-00001",
        &body,
    )
    .await?;
    assert_eq!(denied.0, StatusCode::FORBIDDEN);
    for _ in 0..2 {
        let got = post_code(
            &app,
            "chief-session",
            "tax.compile_return",
            "http-tax-control-00001",
            &body,
        )
        .await?;
        assert_eq!(got.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(got.1, "aifina.tax.ks_critical_refusal");
    }
    drop((app, bus, reads));
    hp.close().await;
    pool.close().await;
    let (pool, bus, reads) = open(pg, &[&c]).await?;
    let race = Call::new("tax.commit", "filing-race", evidence.commit.body.clone());
    access::seal(&pool, &c, command(&bus, &c, race))
        .await
        .map_err(|e| e.to_string())?;
    command(&bus, &c, evidence.late_correction()).await?;
    let (hp2, app2) = authenticated_http::open_http_host(
        pg,
        DB,
        &c,
        placement,
        |bus, _| Ok(bus),
        &sess[..1],
        |_| {},
    )
    .await?;
    let locked = post_code(
        &app2,
        "chief-session",
        "tax.commit",
        "http-tax-locked-00001",
        &evidence.commit.body,
    )
    .await?;
    assert_eq!(locked.0, StatusCode::CONFLICT);
    assert_eq!(locked.1, "aifina.tax.period_locked");
    drop(app2);
    hp2.close().await;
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
    for (f, want) in [
        ("active", 1),
        ("rules", 3),
        ("refused", 1),
        ("events", 7),
        ("tags", 9),
        ("prov", 1),
        ("classified", 8),
    ] {
        assert_eq!(
            audit.try_get::<i64, _>(f).map_err(|e| e.to_string())?,
            want,
            "{f}"
        );
    }
    let bal: Option<String> =
        sqlx::query_scalar("SELECT CAST(SUM(sign*tax_amount_minor) AS TEXT) FROM tax_ledger_entry")
            .fetch_one(&admin)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(bal.as_deref(), Some("0"));
    let rd = async |k: &str, v: serde_json::Value| query(&reads, &c, k, v).await;
    let wr = async |call| run(&bus, call).await;
    let ov_snap = aifina_testkit::tax_reconcile::exercise_coverage_and_overlays(
        &packs.overlays,
        &evidence.unit,
        wr,
        rd,
    )
    .await?;
    let ov_jcs: String = sqlx::query_scalar(
        "SELECT regional_overlays_jcs FROM tax_return_snapshot WHERE org_id=$1 AND id=$2",
    )
    .bind(c.org_id.as_str())
    .bind(&ov_snap)
    .fetch_one(&admin)
    .await
    .map_err(|e| e.to_string())?;
    assert!(ov_jcs.contains("\"reg_exempt\""), "{ov_jcs}");
    tax_scenario::future_amendment(&evidence, &packs.future, wr, rd).await?;
    let (env, dig) =
        tax_scenario::expired_entitlement(&ed25519_dalek::SigningKey::from_bytes(&[1; 32]))?;
    sqlx::query("UPDATE lic_scope_state SET last_accepted_envelope_seq=2,signed_envelope_jcs=$1,payload_sha256=$2 WHERE scope_key IN (SELECT scope_key FROM lic_org_scope_binding WHERE org_id=$3)").bind(env).bind(dig).bind(c.org_id.as_str()).execute(&admin).await.map_err(|e| e.to_string())?;
    let snap = tax_scenario::expired(&evidence, &packs.newer, wr, rd).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT exported_stale_pack FROM tax_return_snapshot WHERE id=$1"
        )
        .bind(snap)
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
    for sql in [
        include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql")
            .to_owned(),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned(),
        tax_history::schema(true)?,
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&pool).await?;
    }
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
    let schema_sql = format!(
        "SELECT (SELECT count(*) FROM pg_trigger WHERE (tgrelid='public.tax_rule'::regclass AND tgname='trg_tax_rule_insert_admission') OR (tgrelid='public.tax_event'::regclass AND tgname='trg_tax_event_cdc_capture')), (SELECT count(*) FROM information_schema.tables WHERE table_schema='public' AND table_name IN {}), (SELECT count(*) FROM pg_indexes WHERE schemaname='public' AND indexname IN ('idx_tax_rule_bitemp','idx_tax_ledger_period','idx_tax_tag_agg')), (SELECT count(*) FROM information_schema.columns WHERE table_schema='public' AND ((table_name='tax_rule' AND column_name='rounding_mode' AND column_default IS NULL) OR (table_name='tax_event' AND column_name='context_snapshot_jcs' AND data_type='text' AND collation_name='C') OR (table_name='tax_ledger_entry' AND column_name='tax_amount_minor' AND data_type='bigint')))",
        tax_scenario::TAX_TABLES_15
    );
    for _ in 0..2 {
        tax::migrate(&pool).await?;
        assert_eq!(query().fetch_all(&pool).await?, old);
        let counts: (i64, i64, i64, i64) = sqlx::query_as(AssertSqlSafe(schema_sql.clone()))
            .fetch_one(&pool)
            .await?;
        assert_eq!(counts, (2, 15, 3, 3));
    }
    pool.close().await;
    Ok(())
}
