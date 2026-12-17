//! Signed Studio publication and concurrent index repair under the real PG19 application role.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "studio_indexes_pg/catalog.rs"]
mod catalog;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_store_pg::{
    PgPool, PgStoreError, TenantPrologueCtx, adapters::metadata::studio_index::build_on_pod,
    begin_read_tx, begin_write_tx, metadata_database as database, with_pg_sandbox_mode,
    with_pg_tx_hook,
};
use aifina_store_sqlite::adapters::metadata::studio_index as jobs;
use aifina_testkit::{TestPg19, studio_indexes_scenario::*};
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use journal_host::{ctx, initialize, open, placement};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tower::ServiceExt;
const DB: &str = "studio_recovery";
fn pg() -> Res<&'static TestPg19> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    Ok(INSTANCE
        .get_or_init(|| TestPg19::start("studio", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
async fn rows(pool: &PgPool, c: &TenantCtx) -> Res<Vec<String>> {
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    let result = sqlx::query_scalar(SNAPSHOT)
        .bind(c.org_id.as_str())
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(result)
}
async fn interrupted(pool: &PgPool, bus: &crate::pg_session::SessionBus, c: &TenantCtx) -> Res {
    let org = c.org_id.to_string();
    let err=with_pg_tx_hook(Arc::new(move |tx|{
        let org=org.clone();
        Box::pin(async move{
            let staged:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM studio_schema_head h JOIN studio_index_job j USING(org_id,is_sandbox) WHERE org_id=$1 AND generation=1 AND field_key='plate_no')")
                .bind(org).fetch_one(tx.conn()).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
            assert!(staged);
            Err(PgStoreError::Metadata(ProblemDetails::from_code("aifina.runtime.shutting_down","before_commit").with_status(503)))
        })
    }),send(bus,c,publish(1,0)?)).await.err().ok_or("before_commit")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (503, "aifina.runtime.shutting_down")
    );
    assert_eq!(rows(pool, c).await?, ["ledger:0:0"]);
    Ok(())
}
// The full signed bundle is independently pinned by restored(). The AST
// digest excludes the attestation and covers the posting hook's WIT world.
fn first_ast_digest() -> Res<String> {
    let mut ast = publish(1, 0)?.body["bundle"].take();
    let attestation = ast["publishGates"]
        .as_object_mut()
        .and_then(|gates| gates.remove("attestation"))
        .ok_or("missing attestation")?;
    let digest = format!("sha256:{}", aifina_core::jcs_sha256_hex(&ast)?);
    assert_eq!(attestation["bundleAstSha256"], digest);
    let world = &mut ast["documents"][0]["proCodeHooks"][0]["wasiWorld"];
    assert_eq!(world, "aifina:docs/doc-posting-hook@1.0.0");
    // Check the pre-rename ABI against its original digest as well.
    *world = "axioma:docs/doc-posting-hook@1.0.0".into();
    assert_eq!(
        aifina_core::jcs_sha256_hex(&ast)?,
        "0447fabd0035060c083f639c3f9a271659629bda37e7a6bab5de7c713a8cadcb"
    );
    Ok(digest)
}
async fn projection(c: &TenantCtx, generation: i64) -> Res {
    let (pool, app) = http::open_http_host(
        pg()?,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("publisher", "org_admin")],
        |s| {
            s.register_human_actor_proof(aifina_ports::HumanActorProof {
                actor_user_id: c.actor_id.clone(),
                session_id: c.session_id.clone(),
                proof_token: "studio-approval".into(),
                issued_at_epoch_seconds: jiff::Timestamp::now().as_second(),
                max_age_seconds: 300,
            })
        },
    )
    .await?;
    let path = "/api/v1/studio/modules/acme.fleet/schema";
    for (url, accept, status) in [
        (
            "/api/v1/studio/modules/acme.absent/schema",
            "application/json",
            404,
        ),
        (path, "application/json", 200),
        (path, "application/vnd.oai.openapi+json", 200),
    ] {
        let request = Request::get(url)
            .header("Authorization", "Bearer publisher")
            .header("Accept", accept)
            .body(Body::empty())?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), status);
        if status == 200 {
            assert_eq!(response.headers()["cache-control"], "private, no-store");
        }
        let bytes = response.into_body().collect().await?.to_bytes();
        let data: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&data)?);
        if status == 404 {
            assert_eq!(data["code"], "aifina.studio.unknown_module");
            assert_eq!(data["status"], 404);
        } else if accept == "application/json" {
            restored(&data, generation, false)?;
        } else {
            assert_eq!(data["openapi"], "3.1.0");
            let ir =
                &data["paths"]["/api/v1/studio/modules/{module}/schema"]["get"]["x-aifina-studio"];
            assert_eq!(
                ir["publishGates"]["attestation"]["bundleAstSha256"],
                first_ast_digest()?
            );
            assert_eq!(ir["catalogs"][0]["fields"][0]["indexed"], true);
            assert_eq!(ir["documents"][0]["headerFields"][0]["indexed"], false);
            assert_ne!(
                data["schemaHash"],
                aifina_api::build_canonical_openapi_document()["schemaHash"]
            );
        }
    }
    for (tag, body, status, code) in [
        (
            "studio-wrong-branch",
            json!({"isSandbox":true}),
            403,
            "axioma.studio.scope_denied",
        ),
        (
            "studio-unproven-rollback",
            rollback(1, FIRST).body,
            403,
            "aifina.auth.ai_execution_forbidden",
        ),
    ] {
        let (actual, _, bytes) = http::http_post_as(
            &app,
            "publisher",
            "/api/v1/metadata/commands/studio.schema.rollback",
            tag,
            &body,
        )
        .await?;
        let p: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(actual, status, "{p}");
        assert_eq!(p["status"], status);
        assert_eq!(p["code"], code);
    }
    let request = Request::post("/api/v1/metadata/commands/studio.schema.rollback")
        .header("Authorization", "Bearer publisher")
        .header("Content-Type", "application/json")
        .header("X-Human-Actor-Proof", "studio-approval")
        .header("Idempotency-Key", "studio-stale-revision")
        .body(Body::from(canonicalize_jcs_bytes(
            &rollback(1, FIRST).body,
        )?))?;
    let response = app.oneshot(request).await?;
    let status = response.status();
    let problem: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(status, 428, "{problem}");
    assert_eq!(problem["code"], "aifina.auth.dual_control_required");
    assert_eq!(problem["status"], 428);
    pool.close().await;
    Ok(())
}
async fn indexes(
    pool: &PgPool,
    c: &TenantCtx,
    other: &TenantCtx,
    won: bool,
    generation: i64,
) -> Res {
    let router = placement(pool, &[c, other]);
    let pg = pg()?;
    let dsn = pg.dsn(DB, "aifina_migrator", "studio_worker");
    let build = || {
        build_on_pod(
            &router,
            c.tenant_id.to_string(),
            c.org_id.to_string(),
            1,
            Some((&dsn, pg.port())),
        )
    };
    let (p, bus, q) = open(pg, &[other]).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&p, &[other]))?;
    let independent = publish(1, 0)?;
    let mut blocker = begin_write_tx(pool, &scope(c)?).await?;
    // A prior writer lets CREATE CONCURRENTLY install the invalid catalog row,
    // then blocks its first scan. No table-wide exclusive lock.
    sqlx::query("LOCK TABLE cst_record IN ROW EXCLUSIVE MODE")
        .execute(blocker.conn())
        .await?;
    let (name, _) = jobs::statement(
        "acme.fleet.vehicle",
        if won {
            "legacy_dispatcher_note"
        } else {
            "plate_no"
        },
        true,
    )?;
    let valid = async || {
        sqlx::query_scalar::<_, bool>(
            "SELECT indisvalid FROM pg_index WHERE indexrelid=to_regclass($1)",
        )
        .bind(format!("public.{name}"))
        .fetch_optional(pool)
        .await
    };
    assert_eq!(valid().await?, None);
    let start = Instant::now();
    let control = async {
        while valid().await? != Some(false) {
            tokio::task::yield_now().await;
        }
        journal_host::command(&bus, other, independent).await?;
        assert_eq!(head(&q, other).await?["revisionId"], FIRST);
        p.close().await;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let (result, other_completed) = tokio::join!(
        build(),
        tokio::time::timeout(Duration::from_millis(1800), control)
    );
    let err = result.err().ok_or("blocked build")?;
    assert!(
        matches!(&err,PgStoreError::Backend(s) if s.starts_with("55P03:")),
        "{err}"
    );
    other_completed??;
    assert!(start.elapsed() >= Duration::from_secs(2));
    assert_eq!(valid().await?, Some(false));
    outcome(
        &rows(pool, c).await?,
        won,
        generation,
        "QUEUED_CONCURRENTLY",
    );
    blocker.rollback().await?;
    let (a, b) = tokio::join!(build(), build());
    a?;
    b?;
    assert_eq!(valid().await?, Some(true));
    for _ in 0..3 {
        build().await?;
    }
    outcome(&rows(pool, c).await?, won, generation, "ACTIVE_READY");
    let count:(i64,i64)=sqlx::query_as("SELECT count(*),count(*) FILTER (WHERE NOT indisvalid) FROM pg_index JOIN pg_class ON indexrelid=oid WHERE indrelid='public.cst_record'::regclass AND relname LIKE 'cst_expr_%'").fetch_one(pool).await?;
    assert_eq!(count, (if won { 3 } else { 2 }, 0));
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    let ids:Vec<String>=sqlx::query_scalar("SELECT id FROM cst_record WHERE org_id=$1 AND NOT is_sandbox AND entity_key='acme.fleet.vehicle' AND data_json ->> 'plate_no'='CST-17'").bind(c.org_id.as_str()).fetch_all(tx.conn()).await?;
    assert_eq!(ids, [VEHICLE]);
    tx.commit().await?;
    let mut tx = begin_read_tx(
        pool,
        &TenantPrologueCtx::from_verified_tenant_ctx(c, 1, true)?,
    )
    .await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM studio_index_job WHERE org_id=$1")
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?,
        0
    );
    tx.commit().await?;
    eprintln!("PG19 55P03 invalid -> valid, physical indexes {count:?}");
    Ok(())
}
async fn scenario(c: &TenantCtx, serial: Option<bool>) -> Res<(bool, Vec<String>)> {
    let (pool, bus, q) = open(pg()?, &[c]).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[c]))?;
    let first = send(&bus, c, publish(1, 0)?).await?;
    assert!(!first.idempotency_replayed);
    populate(&bus, c).await?;
    let mut tx = begin_write_tx(&pool, &scope(c)?).await?;
    sqlx::raw_sql(AssertSqlSafe(lines(&c.org_id)))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    reports(&bus, &q, c).await?;
    advance(&bus, &q, c).await?;
    let barrier = tokio::sync::Barrier::new(2);
    let (won, generation) = compete(&bus, &q, c, serial, async || {
        barrier.wait().await;
    })
    .await?;
    let graph = rows(&pool, c).await?;
    outcome(&graph, won, generation, "QUEUED_CONCURRENTLY");
    if serial.is_none() {
        with_pg_sandbox_mode(true, async {
            assert!(head(&q, c).await?.is_null());
            for n in 200..250 {
                let err = send(&bus, c, waybill(n, 9900, false))
                    .await
                    .err()
                    .ok_or("sandbox waybill without a published branch")?;
                assert_eq!((err.status,err.code.as_str()),(422,"aifina.studio.invalid_revision"));
                // The Studio command resolves the sandbox branch. Exercise the
                // production write guard separately with a non-overlay command.
                let production = aifina_testkit::document_scenario::Call::new(
                    "org.direction.create", &format!("direction-{n}"),
                    json!({"id":aifina_core::PrefixedUlid::generate("dir")?, "name":format!("direction {n}")}),
                );
                let err=send(&bus,c,production).await.err().ok_or("sandbox write")?;
                assert_eq!(
                    (err.status, err.code.as_str()),
                    (403, "axioma.security.rls_violation")
                );
                assert!(err.detail.contains("\"studio_branch\" for table \"cmd_receipt\""),"{err:?}");

                // RLS rejects the receipt before the downstream production guard.
                // Confirm the guard independently inside a valid overlay transaction.
                let branch = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, true)?;
                let mut tx = begin_write_tx(&pool, &branch).await?;
                let error = sqlx::query("SELECT axioma.assert_write_admission($1)")
                    .bind(c.org_id.as_str())
                    .execute(tx.conn())
                    .await
                    .err().ok_or("production admission in sandbox")?;
                let db = error.as_database_error().ok_or("expected PostgreSQL denial")?;
                assert_eq!(db.code().as_deref(), Some("42501"));
                assert!(db.message().starts_with("ERR_SANDBOX_WRITE_FORBIDDEN:"));
                tx.rollback().await?;
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await?;
        assert_eq!(rows(&pool, c).await?, graph);
        let receipt = measure(&bus, c, generation).await?;
        drop((bus, q));
        pool.close().await;
        let (pool, bus, q) = open(pg()?, &[c]).await?;
        let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[c]))?;
        replay(&bus, &q, c, generation + 200, receipt).await?;
        projection(c, generation + 200).await?;
        pool.close().await;
    } else {
        pool.close().await;
    }
    Ok((won, graph))
}
#[tokio::test]
async fn studio_index_recovery() -> Res {
    if !child()? {
        return Ok(());
    }
    let publisher = || TenantCtx {
        active_role_id: "org_admin".into(),
        ..ctx()
    };
    let c = publisher();
    let peer = TenantCtx {
        tenant_id: c.tenant_id.clone(),
        ..publisher()
    };
    let other = publisher();
    let scopes = [&c, &peer, &other];
    let admin = initialize(pg()?, &scopes).await?;
    let (pool, bus, _) = open(pg()?, &scopes).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &scopes))?;
    let fresh = catalog::inspect(&pool).await?;
    sqlx::raw_sql("ALTER ROLE aifina_migrator PASSWORD 'studio_worker';
        CREATE TABLE ddl_log(tag text);
        CREATE FUNCTION log_tables() RETURNS event_trigger LANGUAGE plpgsql SECURITY DEFINER AS $$
        BEGIN INSERT INTO public.ddl_log VALUES(TG_TAG); END $$;
        CREATE EVENT TRIGGER trace_tables ON ddl_command_start WHEN TAG IN ('CREATE TABLE','ALTER TABLE') EXECUTE FUNCTION log_tables();
        GRANT SELECT ON ddl_log TO aifina_runtime").execute(&admin).await?;
    interrupted(&pool, &bus, &c).await?;
    pool.close().await;
    let raced = scenario(&c, None).await?;
    let (pool, _, _) = open(pg()?, &scopes).await?;
    catalog::isolation(&pool, &c, &[&peer, &other]).await?;
    assert_eq!(scenario(&peer, Some(raced.0)).await?, raced);
    eprintln!("PG19 serial = concurrent {raced:?}");
    indexes(&pool, &c, &other, raced.0, if raced.0 { 205 } else { 203 }).await?;
    catalog::upgrade(&admin, &c, &fresh).await?;
    admin.close().await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ddl_log")
            .fetch_one(&pool)
            .await?,
        0
    );
    pool.close().await;
    Ok(())
}
