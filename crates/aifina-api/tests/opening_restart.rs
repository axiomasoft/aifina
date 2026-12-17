//! Cutover through authenticated migration commands on an upgraded PostgreSQL 19 store.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{TenantCtx, canonicalize_jcs_bytes};
use aifina_migration::opening::REPORT;
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, begin_write_tx, metadata_database as database,
    with_pg_custody_context,
};
use aifina_store_sqlite::three_slot_keystore::FileExternalRetentionKeyring;
use aifina_testkit::{TestPg19, document_scenario::Call, vat_scenario::fixtures};
use axum::Router;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};
#[path = "opening_restart/donor.rs"]
mod donor;
#[path = "opening_restart/evidence.rs"]
mod evidence;
#[path = "support/authenticated_http.rs"]
mod http;
use http::jwt_harness;
#[expect(
    dead_code,
    reason = "Read and write sessions use the upgraded database"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[expect(
    dead_code,
    reason = "Only the historical data and digest helpers are shared with intake"
)]
#[path = "support/migration_projection.rs"]
mod projection;
#[expect(dead_code, reason = "Only VAT pack preparation uses metadata commands")]
#[path = "support/vat_http.rs"]
mod vat_http;
use projection::{Check, OLD, PRIOR, PRIOR_BATCH, PRIOR_ROW, PRIOR_RUN};
#[path = "opening_restart/revisions.rs"]
mod revisions;
use donor::RUN;

const DB: &str = "opening_restart";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
#[path = "opening_restart/scope.rs"]
mod scope;
use scope::{isolation, upgrade};
async fn post(
    app: &Router,
    token: &str,
    path: &str,
    key: &str,
    v: Value,
    status: u16,
    code: &str,
) -> Check<bool> {
    let (s, replay, raw) = http::http_post_as(app, token, path, key, &v).await?;
    assert_eq!(s.as_u16(), status, "{key} {raw:?}");
    let body: Value = serde_json::from_slice(&raw)?;
    assert_eq!(canonicalize_jcs_bytes(&body)?, raw);
    if status >= 400 {
        assert_eq!(body["status"], status);
        assert_eq!(body["code"], code);
        let kind = match code {
            "aifina.auth.permission_denied" => "urn:axioma:problem:auth:permission-denied",
            "aifina.migration.unknown_run" => {
                "urn:axioma:problem:unknown:aifina:migration:unknown_run"
            }
            "aifina.migration.run_conflict" => {
                "urn:axioma:problem:unknown:aifina:migration:run_conflict"
            }
            "aifina.migration.invalid_import" => {
                "urn:axioma:problem:unknown:aifina:migration:invalid_import"
            }
            other => return Err(format!("missing RFC 9457 expectation {other}").into()),
        };
        assert_eq!(body["type"], kind);
    }
    Ok(replay)
}

const HISTORY: &str = "opening_history";
const OPEN: &str = "/api/v1/migration/opening";

async fn opening(pg: &TestPg19, admin: &PgPool, c: &TenantCtx, root: &std::path::Path) -> Check {
    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut tx = begin_write_tx(admin, &prologue).await?;
    sqlx::raw_sql(AssertSqlSafe(donor::seed(&c.org_id, &rel, true)?))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let (pool, app, bus) = vat_http::open_http(
        pg,
        HISTORY,
        journal_host::placement,
        &[c],
        &[
            ("chief-sess", c, "chief_accountant"),
            ("admin-sess", c, "org_admin"),
        ],
    )
    .await?;
    licensed_bus::activate_license(bus.as_ref(), c, 1).await?;
    let send =
        async |call: Call| vat_http::http_cmd(&app, vat_http::sess_for(call.key), call).await;
    let (unit, event) = donor::provision(&send, rel.request).await?;
    let (sql, package) = donor::package(&c.org_id, &unit, &event, true)?;
    let mut tx = begin_write_tx(admin, &prologue).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    let host = async || {
        http::open_http_host(
            pg,
            HISTORY,
            c,
            journal_host::placement,
            |bus, _| Ok(bus.with_migration_keyring(keyring(root)?)),
            &[
                ("operator", "chief_accountant"),
                ("viewer", "external_auditor"),
            ],
            |_| {},
        )
        .await
    };
    let (p, a) = host().await?;
    let selector = || json!({"runId":RUN});
    post(
        &a,
        "viewer",
        OPEN,
        "untrusted-opening",
        json!({}),
        403,
        "aifina.auth.permission_denied",
    )
    .await?;
    post(
        &a,
        "operator",
        OPEN,
        "unconfirmed-opening",
        selector(),
        404,
        "aifina.migration.unknown_run",
    )
    .await?;
    post(
        &a,
        "operator",
        "/api/v1/migration/confirm",
        "mapping-approved",
        package,
        200,
        "",
    )
    .await?;
    assert!(
        !post(
            &a,
            "operator",
            OPEN,
            "opening-approved",
            selector(),
            200,
            ""
        )
        .await?
    );
    drop(a);
    p.close().await;
    let (p, a) = host().await?;
    assert!(
        post(
            &a,
            "operator",
            OPEN,
            "opening-approved",
            selector(),
            200,
            ""
        )
        .await?
    );
    post(
        &a,
        "operator",
        OPEN,
        "duplicate-opening",
        selector(),
        409,
        "aifina.migration.run_conflict",
    )
    .await?;
    let router = journal_host::placement(&p, &[c]);
    let read = aifina_store_pg::PgSemanticQuery::new(router.clone());
    let cas = aifina_store_pg::PgFileCustody::new(
        router,
        Arc::new(aifina_store_pg::PerOrgTokenBucket::new()),
    );
    let report = journal_host::query(&read, c, REPORT, selector()).await?;
    evidence::certificate(&report, async |uri: &str| {
        Ok(with_pg_custody_context(
            c.clone(),
            false,
            cas.get_blob_stream(&c.org_id, &CustodyBlobRef(uri.into()), None, None),
        )
        .await?)
    })
    .await?;
    for (sql, shipped) in [(evidence::CONTROLS, false), (evidence::SHIPPED, true)] {
        if shipped {
            send(donor::shipment(&unit)).await?;
        }
        evidence::check(
            sqlx::query_scalar(sql)
                .bind(c.org_id.as_str())
                .fetch_all(admin)
                .await?,
            shipped,
        )?;
    }
    p.close().await;
    pool.close().await;
    Ok(())
}
fn keyring(root: &std::path::Path) -> Result<Arc<FileExternalRetentionKeyring>, String> {
    FileExternalRetentionKeyring::open_outside_db_dir(root.join("keys.json"), &root.join("data"))
        .map(Arc::new)
        .map_err(|e| e.to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_cutover() -> Check {
    if let Ok(stop) = std::env::var(revisions::WORKER) {
        let c: TenantCtx = serde_json::from_str(&std::env::var("OPENING_CTX")?)?;
        let pool = PgPool::connect(&std::env::var("OPENING_DSN")?).await?;
        let bus = aifina_store_pg::PgCommandBus::new(
            journal_host::placement_in(&pool, &[&c], HISTORY),
            Arc::new(aifina_store_pg::PerOrgTokenBucket::new()),
        )
        .with_migration_keyring(keyring(std::path::Path::new(&std::env::var(
            "OPENING_KEYS",
        )?))?);
        let mut tx = begin_write_tx(
            &pool,
            &TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?,
        )
        .await?;
        let ids = sqlx::query_scalar(revisions::CHECKPOINT)
            .bind(c.org_id.as_str())
            .fetch_all(tx.conn())
            .await?;
        tx.rollback().await?;
        let bus =
            pg_session::SessionBus::new(bus, journal_host::placement_in(&pool, &[&c], HISTORY))?;
        return revisions::process(stop.parse()?, ids, async |call| {
            journal_host::command(&bus, &c, call).await
        })
        .await;
    }
    let pg = PG
        .get_or_init(|| TestPg19::start("opening", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let c = journal_host::ctx();
    let sibling = TenantCtx {
        tenant_id: c.tenant_id.clone(),
        ..journal_host::ctx()
    };
    let foreign = journal_host::ctx();
    let others = [&sibling, &foreign];
    let admin = upgrade(pg, &c, others).await?;
    let root = tempfile::tempdir()?;
    Box::pin(opening(pg, &admin, &c, root.path())).await?;
    let mut child = revisions::worker()?;
    child
        .env("OPENING_CTX", aifina_core::canonicalize_jcs_string(&c)?)
        .env(
            "OPENING_DSN",
            pg.dsn(HISTORY, "aifina_runtime", "metadata_runtime"),
        )
        .env("OPENING_KEYS", root.path());
    revisions::interrupt(child).await?;
    let session = async || -> Check<_> {
        let (pool, bus, reads) =
            journal_host::open_in(pg, &[&c, &sibling, &foreign], HISTORY).await?;
        let bus = pg_session::SessionBus::new(
            bus.with_migration_keyring(keyring(root.path())?),
            journal_host::placement_in(&pool, &[&c], HISTORY),
        )?;
        Ok((pool, bus, reads))
    };
    let (a, bus, _) = session().await?;
    let (b, peer, _) = session().await?;
    assert!(
        journal_host::command(&bus, &c, revisions::delivery(5000)?)
            .await?
            .1
    );
    revisions::races(async |i, call| {
        journal_host::command(if i == 0 { &bus } else { &peer }, &c, call)
            .await
            .map(|r| r.1)
    })
    .await?;
    drop((bus, peer));
    a.close().await;
    b.close().await;
    let (pool, _, reads) = session().await?;
    isolation(&pool, &c, others).await?;
    revisions::verify(async |key: &str, v| Ok(journal_host::query(&reads, &c, key, v).await?))
        .await?;
    let export = journal_host::query(
        &reads,
        &c,
        REPORT,
        json!({"runId":RUN,"year":2026,"quarter":1}),
    )
    .await?;
    let summary = aifina_xml_xsd::enterprise_data_stream::stream_enterprise_data(
        export["enterpriseData"]
            .as_str()
            .ok_or("missing quarter")?
            .as_bytes(),
        aifina_core::CurrencyCode::USD,
        |row| {
            assert_eq!(row.reference, "doc_01J00000000000000000000090");
            assert_eq!(
                row.amount.map(|m| (m.currency, m.minor)),
                Some((aifina_core::CurrencyCode::RUB, 8_000_000))
            );
            Ok(())
        },
    )?;
    assert_eq!(
        (summary.format_version.as_str(), summary.object_count),
        ("1.20", 1)
    );
    let (hp, app) = http::open_http_host(
        pg,
        HISTORY,
        &c,
        journal_host::placement,
        |bus, _| Ok(bus.with_migration_keyring(keyring(root.path())?)),
        &[("operator", "chief_accountant")],
        |_| {},
    )
    .await?;
    post(
        &app,
        "operator",
        "/api/v1/migration/sync",
        "stale-document-revision",
        revisions::revision("stale", 10000000).body,
        409,
        "aifina.migration.run_conflict",
    )
    .await?;
    post(
        &app,
        "operator",
        "/api/v1/migration/sync",
        "currency-mismatch",
        revisions::wrong_currency().body,
        422,
        "aifina.migration.invalid_import",
    )
    .await?;
    hp.close().await;
    let hash=sqlx::query_scalar("SELECT encode(version_hash_sha256,'hex') FROM imp_doc_sync_state WHERE org_id=$1 AND source_doc_id=$2 AND is_active").bind(c.org_id.as_str()).bind(revisions::ISOLATED).fetch_one(&admin).await?;
    revisions::totals(
        sqlx::query_scalar(revisions::TOTALS)
            .bind(c.org_id.as_str())
            .fetch_all(&admin)
            .await?,
        hash,
    );
    pool.close().await;
    admin.close().await;
    Ok(())
}
