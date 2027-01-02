//! End-to-end tests for Раздел 5 (`MetadataRegistry → Studio → SchemaGen` live DDL + universal
//! HTTP CRUD/Post/Unpost/Derive/Lookup/Form/List/Report/Print API + FLS + TX1/TX2 CAS + RLS).

#[path = "support/sdk_document_lifecycle_e2e.rs"]
mod lifecycle;

use std::sync::Arc;

#[path = "support/sdk_claim.rs"]
mod sdk_claim;
use aifina_api::{ApiConfig, ApiState, build_router};
use aifina_core::OrgId;
use aifina_sdk::aifina_sdk_metadata::{FieldPermissionSpec, ObjectPermissionSpec};
use aifina_store_pg::sdk_adapters::PgSdkAdapterBundle;
use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use sdk_claim::{build_ext_module, make_jwt, send_json, session_for};
use serde_json::json;
use sqlx::PgPool;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

fn configure_permissions(state: &ApiState) {
    state
        .sdk_runtime
        .set_object_permission(ObjectPermissionSpec {
            object_key: "ext.vendor_group".to_owned(),
            read: Some("ext.vendor_group.read".to_owned()),
            create: Some("ext.vendor_group.write".to_owned()),
            update: Some("ext.vendor_group.write".to_owned()),
            delete: Some("ext.vendor_group.delete".to_owned()),
            post: None,
            unpost: None,
            export: None,
            row_scope_attr: None,
            fields: vec![FieldPermissionSpec {
                field_key: "tax_secret".to_owned(),
                visible: false,
                editable: true,
                masked: false,
                view_ability: Some("ext.vendor_group.read_secret".to_owned()),
                edit_ability: None,
                unmask_ability: None,
            }],
        });
}

async fn check_versioned_delete(
    app: &axum::Router,
    jwt: &str,
    key: &str,
    id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    for (version, expected) in [
        ("malformed", StatusCode::BAD_REQUEST),
        ("2", StatusCode::CONFLICT),
        ("1", StatusCode::OK),
        ("1", StatusCode::NOT_FOUND),
    ] {
        let req = Request::builder()
            .method("DELETE")
            .uri(format!(
                "/api/v1/sdk/objects/{key}/{id}?expectedVersion={version}"
            ))
            .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                "Idempotency-Key",
                format!("meta-delete-{id}-{}", expected.as_u16()),
            )
            .body(Body::from("{}"))?;
        let (status, response, _) = send_json(app, req).await?;
        assert_eq!(status, expected, "{response}");
    }
    Ok(())
}

fn open_disk_host(
    path: &std::path::Path,
) -> Result<Arc<SqliteLifecycleHost>, Box<dyn std::error::Error>> {
    let mut key = Zeroizing::new([0u8; 32]);
    key[0] = 0x42;
    key[31] = 0x24;
    let host = SqliteLifecycleHost::open(
        path.to_path_buf(),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?;
    Ok(Arc::new(host))
}

#[tokio::test]
async fn sdk_metadata_crud_and_extension_patch_sqlite_restart()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("sdk_meta_e2e.db");
    let host = open_disk_host(&db_path)?;
    let bundle = SqliteSdkAdapterBundle::from_host(Arc::clone(&host))?;

    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    state.sdk_runtime.attach_sqlite_domain_bundle(bundle)?;
    state
        .sdk_runtime
        .register_and_boot_aifina_module(build_ext_module()?)?;
    configure_permissions(&state);

    // 1. Fail-closed when enable_migrations = false.
    let err = state
        .sdk_runtime
        .promote_metadata(false)
        .await
        .err()
        .ok_or("expected 503 when migrations disabled")?;
    assert_eq!(err.status, 503);
    assert_eq!(err.code.as_str(), "aifina.schema.migration_required");

    // 2. Apply DDL with enable_migrations = true and verify sqlite_master + PRAGMA table_info.
    let receipt = state.sdk_runtime.promote_metadata(true).await?;
    assert_eq!(receipt.status, "applied");
    assert!(receipt.tables_created >= 3);

    let so_table = aifina_store_sqlite::sdk_adapters::metadata_ddl::entity_physical_table(
        "enterprise.sales_order",
    );
    let claim_table =
        aifina_store_sqlite::sdk_adapters::metadata_ddl::entity_physical_table("ext.goods_claim");
    let lines_table = aifina_store_sqlite::sdk_adapters::metadata_ddl::entity_physical_table(
        "ext.goods_claim.lines",
    );
    let (has_so, has_claim, has_lines, has_zone) = host
        .with_reader(move |conn| {
            let exists = |t: &str| -> Result<bool, rusqlite::Error> {
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                    rusqlite::params![t],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
            };
            let mut has_zone = false;
            if exists(&so_table).unwrap_or(false) {
                let mut stmt = conn
                    .prepare(&format!("PRAGMA table_info({so_table})"))
                    .map_err(|e| {
                        aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                            e.to_string(),
                        )
                    })?;
                let cols = stmt.query_map([], |r| r.get::<_, String>(1)).map_err(|e| {
                    aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                        e.to_string(),
                    )
                })?;
                for c in cols.flatten() {
                    if c == "delivery_zone" {
                        has_zone = true;
                    }
                }
            }
            Ok((
                exists(&so_table).unwrap_or(false),
                exists(&claim_table).unwrap_or(false),
                exists(&lines_table).unwrap_or(false),
                has_zone,
            ))
        })
        .await?;
    assert!(
        has_so && has_claim && has_lines,
        "expected compiled tables in sqlite_master"
    );
    assert!(
        has_zone,
        "expected ExtensionPatch column `delivery_zone` on enterprise.sales_order"
    );

    // 3. Exercise full 9-barrier HTTP API.
    let org_id = state.default_org_id.clone();
    let owner = session_for(org_id.clone(), 1, 1);
    let reader = session_for(org_id.clone(), 2, 1);
    let no_perm = session_for(org_id.clone(), 3, 1);
    let stale = session_for(org_id.clone(), 1, 77);

    let pr = &state.sdk_runtime.policy_resolver;
    pr.set_policy_epoch(org_id.as_str(), 1);
    for ab in [
        "ext.vendor_group.read",
        "ext.vendor_group.write",
        "ext.vendor_group.delete",
        "ext.vendor_group.read_secret",
    ] {
        pr.grant_module_ability(org_id.as_str(), owner.actor_id.as_str(), ab);
    }
    pr.grant_module_ability(
        org_id.as_str(),
        reader.actor_id.as_str(),
        "ext.vendor_group.read",
    );

    let owner_jwt = make_jwt(&state, &owner);
    let reader_jwt = make_jwt(&state, &reader);
    let noperm_jwt = make_jwt(&state, &no_perm);
    let stale_jwt = make_jwt(&state, &stale);
    let app = build_router(Arc::clone(&state));

    // POST create catalog + idempotency replay
    let create_body = json!({
        "code": "VG-01",
        "title": "Primary Suppliers",
        "fields": { "title": "Primary Suppliers", "tax_secret": "TOP-SECRET-INN" }
    });
    let (st, created, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/objects/ext.vendor_group")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "meta-e2e-create-vg-0001")
            .body(Body::from(create_body.to_string()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED, "create failed: {created}");
    let vg_id = created["data"]["id"]
        .as_str()
        .ok_or("missing vg id")?
        .to_owned();
    assert_eq!(created["data"]["fields"]["tax_secret"], "TOP-SECRET-INN");

    let (st_rep, _, rep_hdrs) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/objects/ext.vendor_group")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "meta-e2e-create-vg-0001")
            .body(Body::from(create_body.to_string()))?,
    )
    .await?;
    assert_eq!(st_rep, StatusCode::CREATED);
    assert_eq!(
        rep_hdrs
            .get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );

    // 403 without read ability
    let (st_403, _, _) = send_json(
        &app,
        Request::builder()
            .uri(format!("/api/v1/sdk/objects/ext.vendor_group/{vg_id}"))
            .header(header::AUTHORIZATION, format!("Bearer {noperm_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_403, StatusCode::FORBIDDEN);

    // FLS: reader lacks read_secret -> tax_secret hidden in GET & form
    let (st_r, reader_doc, _) = send_json(
        &app,
        Request::builder()
            .uri(format!("/api/v1/sdk/objects/ext.vendor_group/{vg_id}"))
            .header(header::AUTHORIZATION, format!("Bearer {reader_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_r, StatusCode::OK);
    assert!(reader_doc["fields"].get("tax_secret").is_none());

    let (st_f_r, form_r, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/forms/ext.vendor_group/item")
            .header(header::AUTHORIZATION, format!("Bearer {reader_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_f_r, StatusCode::OK);
    assert!(!form_r.to_string().contains("tax_secret"));

    let (st_f_o, form_o, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/forms/ext.vendor_group/item")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_f_o, StatusCode::OK);
    assert!(form_o.to_string().contains("tax_secret"));

    // Lookup + List
    let (st_lkp, lkp, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/objects/ext.vendor_group/lookup?q=primary")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_lkp, StatusCode::OK);
    assert_eq!(lkp["items"].as_array().map(Vec::len), Some(1));

    let (st_lst, _, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/lists/ext.vendor_group")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_lst, StatusCode::OK);

    // ExtensionPatch PATCH on enterprise.sales_order + stale expectedVersion 409
    let (st_so, so_created, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/objects/enterprise.sales_order")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "meta-e2e-create-so-0001")
            .body(Body::from(
                json!({"economicDate": "2026-06-01", "code": "SO-1", "title": "Order 1", "fields": {"delivery_zone": "NORTH"}})
                    .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st_so, StatusCode::CREATED);
    let so_id = so_created["data"]["id"]
        .as_str()
        .ok_or("missing so id")?
        .to_owned();

    let (st_p, so_patched, _) = send_json(
        &app,
        Request::builder()
            .method("PATCH")
            .uri(format!(
                "/api/v1/sdk/objects/enterprise.sales_order/{so_id}"
            ))
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "meta-e2e-patch-so-0001")
            .body(Body::from(
                json!({"expectedVersion": 1, "fields": {"delivery_zone": "WEST-EU"}}).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st_p, StatusCode::OK);
    assert_eq!(so_patched["data"]["fields"]["delivery_zone"], "WEST-EU");
    assert_eq!(so_patched["data"]["version"], 2);

    let (st_conf, _, _) = send_json(
        &app,
        Request::builder()
            .method("PATCH")
            .uri(format!(
                "/api/v1/sdk/objects/enterprise.sales_order/{so_id}"
            ))
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "meta-e2e-patch-so-stale")
            .body(Body::from(
                json!({"expectedVersion": 1, "fields": {"delivery_zone": "STALE"}}).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st_conf, StatusCode::CONFLICT);

    // Stale policy_epoch rejected
    let (st_ep, _, _) = send_json(
        &app,
        Request::builder()
            .uri("/api/v1/sdk/objects/ext.vendor_group")
            .header(header::AUTHORIZATION, format!("Bearer {stale_jwt}"))
            .body(Body::empty())?,
    )
    .await?;
    assert!(
        st_ep == StatusCode::UNAUTHORIZED || st_ep == StatusCode::CONFLICT,
        "expected 401/409 for stale policy_epoch, got {st_ep}"
    );

    check_versioned_delete(&app, &owner_jwt, "ext.vendor_group", &vg_id).await?;

    state.set_clock_override_epoch_secs(Some(1_800_000_000));
    let doc_id = lifecycle::exercise(&app, &state, &owner, &owner_jwt).await?;
    lifecycle::check_events(&host, &org_id, &doc_id).await?;
    state.set_clock_override_epoch_secs(None);

    // Report + Print
    let (st_rpt, _, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/reports/ext.claim_summary/run")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"fromDate": "2026-01-01", "toDate": "2026-12-31"}).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st_rpt, StatusCode::OK);

    let (st_prt, prt, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/print/ext.claim_pdf")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"documentId": doc_id, "format": "pdf_a2u"}).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st_prt, StatusCode::OK, "print failed: {prt}");

    // 4. REAL DISK RESTART: drop state & host, reopen exact same DB file.
    drop(app);
    drop(state);
    drop(host);

    let reopened = open_disk_host(&db_path)?;
    let reopened_bundle = SqliteSdkAdapterBundle::from_host(Arc::clone(&reopened))?;
    let state2 = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    state2
        .sdk_runtime
        .attach_sqlite_domain_bundle(reopened_bundle)?;
    state2
        .sdk_runtime
        .register_and_boot_aifina_module(build_ext_module()?)?;
    configure_permissions(&state2);
    // Schema already migrated -> promote_metadata(false) MUST succeed as noop!
    let noop = state2.sdk_runtime.promote_metadata(false).await?;
    assert_eq!(noop.status, "noop");

    state2.sdk_runtime.policy_resolver.grant_module_ability(
        org_id.as_str(),
        owner.actor_id.as_str(),
        "ext.vendor_group.read",
    );
    let jwt2 = make_jwt(&state2, &owner);
    let app2 = build_router(Arc::clone(&state2));

    let (st_after, so_after, _) = send_json(
        &app2,
        Request::builder()
            .uri(format!(
                "/api/v1/sdk/objects/enterprise.sales_order/{so_id}"
            ))
            .header(header::AUTHORIZATION, format!("Bearer {jwt2}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_after, StatusCode::OK);
    assert_eq!(
        so_after["data"]["fields"]["delivery_zone"]
            .as_str()
            .or_else(|| so_after["fields"]["delivery_zone"].as_str()),
        Some("WEST-EU")
    );
    Ok(())
}

#[tokio::test]
async fn sdk_metadata_crud_and_rls_pg19() -> Result<(), Box<dyn std::error::Error>> {
    let Ok(admin_url) = std::env::var("AIFINA_TEST_PG19_ADMIN_URL") else {
        eprintln!("SKIPPED: AIFINA_TEST_PG19_ADMIN_URL not set");
        return Ok(());
    };
    let app_url = std::env::var("AIFINA_TEST_PG19_APP_URL")
        .map_err(|_| "AIFINA_TEST_PG19_APP_URL must be set")?;

    let admin_pool = PgPool::connect(&admin_url).await?;
    sqlx::raw_sql(
        r#"
        CREATE SCHEMA IF NOT EXISTS axioma;
        CREATE OR REPLACE FUNCTION axioma.current_tenant_id()
        RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
            SELECT NULLIF(current_setting('axioma.tenant_id', true), '') COLLATE "C";
        $$;
        CREATE OR REPLACE FUNCTION axioma.current_org_id()
        RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
            SELECT NULLIF(current_setting('axioma.org_id', true), '') COLLATE "C";
        $$;
        DO $$
        BEGIN
            IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
                GRANT USAGE ON SCHEMA axioma TO aifina_app;
            END IF;
            IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
                GRANT USAGE ON SCHEMA axioma TO axioma_app;
            END IF;
        END $$;
        "#,
    )
    .execute(&admin_pool)
    .await?;
    PgSdkAdapterBundle::apply_schema(&admin_pool).await?;

    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    state
        .sdk_runtime
        .register_and_boot_aifina_module(build_ext_module()?)?;
    configure_permissions(&state);

    // 1. enable_migrations=false fails closed 503.
    let err = state
        .sdk_runtime
        .promote_metadata_pg_admin(&admin_pool, false)
        .await
        .err()
        .ok_or("expected 503 before PG19 migration")?;
    assert_eq!(err.status, 503);

    // 2. Apply DDL with FORCE RLS and verify pg_tables + information_schema + pg_class.
    let receipt = state
        .sdk_runtime
        .promote_metadata_pg_admin(&admin_pool, true)
        .await?;
    assert_eq!(receipt.status, "applied");

    let so_table = aifina_store_pg::sdk_adapters::metadata_ddl::entity_physical_table(
        "enterprise.sales_order",
    );
    let has_zone: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_schema='public' AND table_name=$1 AND column_name='delivery_zone')",
    )
    .bind(&so_table)
    .fetch_one(&admin_pool)
    .await?;
    assert!(
        has_zone,
        "expected delivery_zone column on PG19 `{so_table}`"
    );

    let (rls_on, rls_forced): (bool, bool) = sqlx::query_as(
        "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE relname = $1",
    )
    .bind(&so_table)
    .fetch_one(&admin_pool)
    .await?;
    assert!(
        rls_on && rls_forced,
        "PG19 `{so_table}` must have ENABLE + FORCE RLS"
    );
    admin_pool.close().await;

    // 3. Attach non-superuser aifina_app pool and verify cross-org RLS isolation via HTTP.
    let app_pool = PgPool::connect(&app_url).await?;
    state
        .sdk_runtime
        .attach_pg_domain_bundle(PgSdkAdapterBundle::new(app_pool))?;

    // Isolate balances and period closure across repeated runs against the same PG database.
    let org_a = OrgId::generate();
    let org_b = OrgId::from_parts(1_700_000_000_000, 0, 222);
    let user_a = session_for(org_a.clone(), 1, 1);
    let user_b = session_for(org_b.clone(), 2, 1);
    let jwt_a = make_jwt(&state, &user_a);
    let jwt_b = make_jwt(&state, &user_b);
    let app = build_router(Arc::clone(&state));

    let claim_id = lifecycle::exercise(&app, &state, &user_a, &jwt_a).await?;
    state.sdk_runtime.policy_resolver.grant_module_ability(
        user_b.org_id.as_str(),
        user_b.actor_id.as_str(),
        "ext.claim.update",
    );
    let (status, _, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri(format!(
                "/api/v1/sdk/documents/ext.goods_claim/{claim_id}/validate"
            ))
            .header(header::AUTHORIZATION, format!("Bearer {jwt_b}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "pg19-claim-cross-org")
            .body(Body::from(json!({"expectedVersion":4}).to_string()))?,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (st_a, created, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/objects/enterprise.sales_order")
            .header(header::AUTHORIZATION, format!("Bearer {jwt_a}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "pg19-meta-so-0001")
            .body(Body::from(json!({"economic_date": "2026-06-01", "code": "SO-PG-1", "title": "PG Order", "fields": {"delivery_zone": "NORTH"}}).to_string()))?,
    )
    .await?;
    assert_eq!(st_a, StatusCode::CREATED);
    let so_id = created["data"]["id"]
        .as_str()
        .ok_or("missing so id")?
        .to_owned();

    // Org B cannot see Org A's record under FORCE RLS.
    let (st_b, _, _) = send_json(
        &app,
        Request::builder()
            .uri(format!(
                "/api/v1/sdk/objects/enterprise.sales_order/{so_id}"
            ))
            .header(header::AUTHORIZATION, format!("Bearer {jwt_b}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(
        st_b,
        StatusCode::NOT_FOUND,
        "FORCE RLS must hide org A row from org B"
    );
    check_versioned_delete(&app, &jwt_a, "enterprise.sales_order", &so_id).await?;
    Ok(())
}
