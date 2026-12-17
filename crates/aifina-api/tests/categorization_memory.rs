//! Live PG19 halfvec projection, paired RLS and authenticated bank memory.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[expect(
    dead_code,
    reason = "Use the authenticated host for read-only requests"
)]
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "support/categorization.rs"]
mod fixture;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{OrgId, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx, apply_data_plane_p23_migrations, begin_write_tx,
    metadata_database as database,
};
use aifina_store_sqlite::adapters::scenario;
use aifina_testkit::TestPg19;
use axum::{body::Body, http::Request};
use fixture::*;
use http_body_util::BodyExt;
use journal_host::*;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
use tower::ServiceExt;

const DB: &str = "categorization";
const IMAGE: &str = "pgvector/pgvector:pg19-trixie@sha256:982950097fbc56a7e66f3e2a064d767c7421bd58cf879d9ea1e4be403e2bb837";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const INSERT: &str = "INSERT INTO org_categorization_embedding(org_id,id,model_revision,embedding)
        VALUES($1,$2,$3,CAST(CAST($4 AS text) AS halfvec))";

async fn write<'a>(pool: &'a PgPool, c: &TenantCtx) -> Check<TenantTx<'a>> {
    Ok(begin_write_tx(
        pool,
        &TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?,
    )
    .await?)
}

async fn catalog(pool: &PgPool) -> Check<Vec<String>> {
    let identity:(String,bool,bool)=sqlx::query_as("SELECT current_user::text,pg_has_role(current_user,'axioma_app','USAGE'),rolsuper OR rolbypassrls FROM pg_roles WHERE rolname=current_user")
        .fetch_one(pool).await?;
    assert_eq!(identity, ("aifina_runtime".into(), true, false));
    let ty:String=sqlx::query_scalar("SELECT format_type(atttypid,atttypmod) FROM pg_attribute
        WHERE attrelid='org_categorization_embedding'::regclass AND attname='embedding' AND attnotnull")
        .fetch_one(pool).await?;
    assert_eq!(ty, "halfvec(512)");
    let guards: Vec<String> = sqlx::query_scalar(
        "SELECT p.proname::text FROM pg_trigger t JOIN pg_proc p ON p.oid=t.tgfoid
         WHERE t.tgrelid='org_categorization_embedding'::regclass AND t.tgenabled='O'
         AND p.proname IN ('fn_write_admission_stmt_guard','fn_capture_migration_cdc') ORDER BY 1",
    )
    .fetch_all(pool)
    .await?;
    assert_eq!(
        guards,
        ["fn_capture_migration_cdc", "fn_write_admission_stmt_guard"]
    );
    let grants:(bool,bool,bool,bool)=sqlx::query_as("SELECT has_table_privilege('axioma_app',oid,'SELECT'),
        has_table_privilege('axioma_app',oid,'INSERT'),has_table_privilege('axioma_app',oid,'UPDATE'),
        has_table_privilege('axioma_app',oid,'DELETE') FROM pg_class WHERE oid='org_categorization_embedding'::regclass
        AND relrowsecurity AND relforcerowsecurity AND row_security_active(oid)").fetch_one(pool).await?;
    assert_eq!(grants, (true, true, true, false));
    let policies:Vec<String>=sqlx::query_scalar("SELECT policyname::text FROM pg_policies
        WHERE tablename='org_categorization_embedding' AND roles=ARRAY['axioma_app']::name[]
          AND ((cmd='ALL' AND permissive='RESTRICTIVE' AND qual LIKE '%org_id%current_org_id%' AND with_check LIKE '%org_id%current_org_id%')
          OR (permissive='PERMISSIVE' AND ((cmd='SELECT' AND qual LIKE '%current_actor_id%')
          OR (cmd='INSERT' AND with_check LIKE '%current_active_persona%')
          OR (cmd='UPDATE' AND qual LIKE '%current_actor_id%' AND with_check LIKE '%current_org_id%')))) ORDER BY 1")
        .fetch_all(pool).await?;
    assert_eq!(
        policies,
        [
            "axg_scope_insert",
            "axg_scope_select",
            "axg_scope_update",
            "axg_tenant"
        ]
    );
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint
        WHERE conrelid='org_categorization_embedding'::regclass AND convalidated ORDER BY 1",
    )
    .fetch_all(pool)
    .await?;
    for key in [
        "FOREIGN KEY (org_id, id) REFERENCES org_categorization_memory(org_id, id)",
        "PRIMARY KEY (org_id, id)",
    ] {
        assert!(keys.iter().any(|k| k == key), "{keys:?}");
    }
    Ok(keys)
}

async fn insert(
    tx: &mut TenantTx<'_>,
    org: &str,
    id: &str,
    model: &str,
    vector: &str,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(INSERT)
        .bind(org)
        .bind(id)
        .bind(model)
        .bind(vector)
        .execute(tx.conn())
        .await?
        .rows_affected())
}
async fn isolation(pool: &PgPool, c: &TenantCtx, foreign: &[TenantCtx], edited: bool) -> Check {
    for ctx in [c, &foreign[0], &foreign[1]] {
        let local = ctx.org_id == c.org_id;
        let mut tx = write(pool, ctx).await?;
        let counts:(i64,i64,i64)=sqlx::query_as("SELECT
            (SELECT count(*) FROM org_categorization_memory WHERE org_id=$1),
            (SELECT count(*) FROM org_categorization_embedding WHERE org_id=$1),
            (SELECT count(*) FROM org_categorization_embedding e JOIN org_categorization_memory m USING(org_id,id) WHERE m.org_id=$1)")
            .bind(ORG).fetch_one(tx.conn()).await?;
        assert_eq!(counts, if local { (9, 7, 7) } else { (0, 0, 0) });
        if local {
            let streak: i64 = sqlx::query_scalar(STREAK)
                .bind(ORG)
                .bind(FIRST)
                .fetch_one(tx.conn())
                .await?;
            assert_eq!(streak, if edited { 0 } else { 20 });
        }
        let updated = sqlx::query(
            "UPDATE org_categorization_embedding SET embedding=embedding WHERE org_id=$1 AND id=$2",
        )
        .bind(ORG)
        .bind(FIRST)
        .execute(tx.conn())
        .await?;
        assert_eq!(updated.rows_affected(), u64::from(local));
        tx.rollback().await?;
    }
    let valid = canonicalize_jcs_string(&vector(QUERY)?)?;
    for ctx in foreign {
        for (org, id, state) in [
            (ORG, memory_id("44"), "42501"),
            (ctx.org_id.as_str(), FIRST.into(), "23503"),
        ] {
            let mut tx = write(pool, ctx).await?;
            let e = insert(&mut tx, org, &id, MODEL, &valid)
                .await
                .err()
                .ok_or("unexpected success for cross-scope insert")?;
            assert_eq!(
                e.as_database_error().and_then(|d| d.code()).as_deref(),
                Some(state),
                "{e}"
            );
            tx.rollback().await?;
        }
    }
    Ok(())
}

async fn seed(pool: &PgPool, c: &TenantCtx) -> Check {
    let mut tx = write(pool, c).await?;
    for (id, text) in SAMPLES {
        let input = canonicalize_jcs_string(&vector(text)?)?;
        assert_eq!(
            insert(&mut tx, ORG, &memory_id(id), MODEL, &input).await?,
            1
        );
    }
    tx.commit().await?;
    let valid = canonicalize_jcs_string(&vector(QUERY)?)?;
    let zero = canonicalize_jcs_string(&vec![0; 512])?;
    for (revision, input, state) in [
        ("unknown", valid.as_str(), "23514"),
        (MODEL, &zero, "23514"),
        (MODEL, "[1]", "22000"),
        (MODEL, "[broken]", "22P02"),
    ] {
        let mut tx = write(pool, c).await?;
        let e = insert(&mut tx, ORG, &memory_id("44"), revision, input)
            .await
            .err()
            .ok_or("unexpected success for invalid embedding")?;
        assert_eq!(
            e.as_database_error().and_then(|d| d.code()).as_deref(),
            Some(state),
            "{e}"
        );
        tx.rollback().await?;
    }
    Ok(())
}

async fn http(pg: &TestPg19, c: &TenantCtx) -> Check {
    let (pool, app) = authenticated_http::open_http_host(
        pg,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("operator", "chief_accountant")],
        |_| {},
    )
    .await?;
    for (v, status) in [(filters(true)?, 200), (json!({}), 422)] {
        let encoded = canonicalize_jcs_string(&v)?
            .replace('%', "%25")
            .replace(' ', "%20")
            .replace('"', "%22")
            .replace('{', "%7B")
            .replace('}', "%7D");
        let req = Request::get(format!(
            "/api/v1/metadata/views/{}?filters={encoded}",
            scenario::MEMORY
        ))
        .header("Authorization", "Bearer operator")
        .body(Body::empty())?;
        let (parts, body) = app.clone().oneshot(req).await?.into_parts();
        let raw = body.collect().await?.to_bytes();
        let value: Value = serde_json::from_slice(&raw)?;
        assert_eq!(parts.status.as_u16(), status, "{value}");
        assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&value)?);
        if status == 200 {
            assert_eq!(value["data"], expect(&HYBRID));
        } else {
            assert_eq!(
                parts.headers["content-type"],
                "application/problem+json; charset=utf-8"
            );
            assert_eq!(value["code"], "aifina.validation.invalid_payload");
            assert_eq!(
                value["type"],
                "urn:axioma:problem:validation:invalid-payload"
            );
            assert_eq!(value["status"], 422);
        }
    }
    drop(app);
    pool.close().await;
    Ok(())
}

async fn fresh(pg: &TestPg19, admin: &PgPool) -> Check<Vec<String>> {
    sqlx::raw_sql("CREATE DATABASE memory_fresh")
        .execute(admin)
        .await?;
    let db = PgPool::connect(&pg.dsn("memory_fresh", "postgres", "metadata_admin")).await?;
    sqlx::raw_sql("CREATE EXTENSION vector")
        .execute(&db)
        .await?;
    db.close().await;
    initialize_in(pg, &[], "memory_fresh").await?.close().await;
    let (pool, _, _) = open_in(pg, &[], "memory_fresh").await?;
    let keys = catalog(&pool).await?;
    pool.close().await;
    Ok(keys)
}

#[tokio::test]
async fn pg_confirmed_history() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start_image("memory", DB, "metadata_admin", IMAGE, &[]))
        .as_ref()
        .map_err(String::as_str)?;
    let c = TenantCtx {
        org_id: OrgId::parse(ORG)?,
        ..ctx()
    };
    let foreign = peers(&c);
    let contexts = [&c, &foreign[0], &foreign[1]];
    let admin = initialize(pg, &contexts).await?;
    let version: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::integer")
        .fetch_one(&admin)
        .await?;
    assert_eq!(version / 10000, 19);
    let mut setup = write(&admin, &c).await?;
    sqlx::raw_sql(AssertSqlSafe(history(false)))
        .execute(setup.conn())
        .await?;
    setup.commit().await?;
    let (pool, _, reads) = open(pg, &contexts).await?;
    assert_eq!(
        query(&reads, &c, scenario::MEMORY, filters(false)?).await?,
        expect(&LEXICAL)
    );
    denied(
        &reads,
        &c,
        filters(true)?,
        503,
        "aifina.scenario.embedding_unavailable",
    )
    .await?;
    let keys = fresh(pg, &admin).await?;
    sqlx::raw_sql("CREATE EXTENSION vector")
        .execute(&admin)
        .await?;
    let ext: String =
        sqlx::query_scalar("SELECT extversion FROM pg_extension WHERE extname='vector'")
            .fetch_one(&admin)
            .await?;
    eprintln!("PG {version} vector {ext} model {MODEL}");
    for i in 0..2 {
        apply_data_plane_p23_migrations(&admin).await?;
        assert_eq!(catalog(&pool).await?, keys);
        if i == 0 {
            assert_eq!(
                query(&reads, &c, scenario::MEMORY, filters(true)?).await?,
                expect(&LEXICAL)
            );
            seed(&pool, &c).await?;
        }
        isolation(&pool, &c, &foreign, false).await?;
        verify(&reads, &c, &foreign, false).await?;
    }
    let wrong = TenantCtx {
        tenant_id: foreign[1].tenant_id.to_owned(),
        ..c.to_owned()
    };
    for v in [json!({}), filters(true)?] {
        denied(&reads, &wrong, v, 403, "axioma.authz.access_denied").await?;
    }
    invalid_requests(&reads, &c).await?;
    http(pg, &c).await?;
    pool.close().await;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    assert_eq!(catalog(&pool).await?, keys);
    verify(&reads, &c, &foreign, false).await?;
    let mut setup = write(&admin, &c).await?;
    sqlx::raw_sql(AssertSqlSafe(accounts()))
        .execute(setup.conn())
        .await?;
    sqlx::query(
        "INSERT INTO agt_autonomy_grants(id,tenant_id,org_id,issuer_identity_id,cap_minor,currency)
        VALUES('grt_01J00000000000000000000020',$1,$2,$3,100,'USD')",
    )
    .bind(c.tenant_id.as_str())
    .bind(ORG)
    .bind(c.actor_id.as_str())
    .execute(setup.conn())
    .await?;
    setup.commit().await?;
    draft(&bus, &c).await?;
    let mut setup = write(&admin, &c).await?;
    assert_eq!(
        sqlx::query(LINK)
            .bind(PARTY)
            .bind(ORG)
            .bind(DOC)
            .execute(setup.conn())
            .await?
            .rows_affected(),
        1
    );
    setup.commit().await?;
    edit(&bus, &c).await?;
    verify(&reads, &c, &foreign, true).await?;
    pool.close().await;
    admin.close().await;
    let (pool, _, reads) = open(pg, &contexts).await?;
    assert_eq!(catalog(&pool).await?, keys);
    isolation(&pool, &c, &foreign, true).await?;
    verify(&reads, &c, &foreign, true).await?;
    pool.close().await;
    Ok(())
}
