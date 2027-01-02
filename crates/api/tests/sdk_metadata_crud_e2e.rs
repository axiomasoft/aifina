//! End-to-end tests for Раздел 5 (`MetadataRegistry → Studio → SchemaGen` live DDL + universal
//! HTTP CRUD/Post/Unpost/Derive/Lookup/Form/List/Report/Print API + FLS + TX1/TX2 CAS + RLS).

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router, sign_session_jwt};
use aifina_core::{
    AccessRequirement, ActorId, ActorKind, CurrencyCode, Money, OrgId, SessionId, TenantCtx,
    TenantId, TrustTier,
};
use aifina_sdk::AifinaModuleBuilder;
use aifina_sdk::aifina_sdk_domain::{AccumulationBalanceQuery, DocumentStatusTransition};
use aifina_sdk::aifina_sdk_forms::{
    PrintOutputFormat, PrintTemplateBuilder, ReportAggregate, ReportDefinitionBuilder,
};
use aifina_sdk::aifina_sdk_metadata::{
    AccumulationRegisterBuilder, CatalogBuilder, DocumentBuilder, FieldPermissionSpec,
    MetadataExtensionPatch, ObjectPermissionSpec, TabularSectionBuilder, field_money, field_qty,
    field_text,
};
use aifina_sdk::aifina_sdk_workflow::DocumentStatus;
use aifina_sdk::erp_sdk_ports::{AbilitySensitivity, AbilityWriteTier};
use aifina_store_pg::EpochPair;
use aifina_store_pg::sdk_adapters::PgSdkAdapterBundle;
use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeroize::Zeroizing;

fn make_jwt(state: &ApiState, session: &BearerSession) -> String {
    let sk = SigningKey::from_bytes(&[0x5A; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-m5-k1", sk.verifying_key());
    let _ = state.authz.with_lock(|a| {
        a.staff_epochs
            .entry(session.actor_id.to_string())
            .or_insert(session.staff_epoch);
        let _ = a.registry.grant_role_to_user(
            aifina_authz::UserRoleAssignment {
                id: format!("asgn_{}_{}", session.org_id, session.actor_id),
                org_id: session.org_id.clone(),
                user_id: session.actor_id.to_string(),
                role_id: aifina_authz::PersonaId::Owner.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: Some(4_102_444_800),
                granted_by: "system".into(),
                grant_reason: "sdk_metadata_crud_e2e".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "sdk-m5-k1",
        &sk,
        session,
        EpochPair::new(1, session.policy_epoch),
        EpochPair::new(1, session.staff_epoch),
        4_102_444_800,
    )
    .unwrap_or_default()
}

fn session_for(org_id: OrgId, actor_suffix: u64, policy_epoch: u64) -> BearerSession {
    BearerSession {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
        org_id,
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, actor_suffix),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, actor_suffix),
        active_role_id: "owner".to_owned(),
        policy_epoch,
        staff_epoch: 1,
        visible_direction_ids: String::new(),
        read_sensitive: false,
    }
}

fn build_ext_module() -> Result<Arc<aifina_sdk::BuiltAifinaModule>, aifina_core::ProblemDetails> {
    let vendor_group = CatalogBuilder::new("ext.vendor_group", "Vendor Groups")
        .hierarchical()
        .field(field_text("title", "Title", 120, true))
        .field(field_text("tax_secret", "Tax Secret Note", 120, false))
        .build()?;

    let claim_reg = AccumulationRegisterBuilder::new("ext.claim_balance", "Claim Balance")
        .balances()
        .forbid_negative()
        .dimension(field_text("vendor", "Vendor", 64, true))
        .qty_resource("qty", "Quantity")
        .money_resource("amount", "Amount")
        .build()?;

    let goods_claim = DocumentBuilder::new("ext.goods_claim", "Goods Claim")
        .header_field(field_text("vendor", "Vendor", 64, true))
        .header_field(field_money("total", "Total", false))
        .tabular_section(
            TabularSectionBuilder::new("lines", "Claim Lines")
                .field(field_text("sku", "SKU", 64, true))
                .field(field_qty("qty", "Qty", true))
                .field(field_money("amount", "Amount", true))
                .min_rows(1)
                .build(),
        )
        .target_register("ext.claim_balance")
        .print_template("ext.claim_pdf")
        .build()?;

    let report =
        ReportDefinitionBuilder::new("ext.claim_summary", "Claim Summary", "ext.claim_balance")
            .dimension("vendor")
            .measure("amount", "Amount", ReportAggregate::Sum)
            .formats(&["json"])
            .access(AccessRequirement::authenticated())
            .build()?;

    let print_tpl = PrintTemplateBuilder::new("ext.claim_pdf", "Claim PDF", "typst:ext_claim_v1")
        .for_doc_kind("ext.goods_claim")
        .formats(&[PrintOutputFormat::PdfA2u])
        .build()?;

    let patch = MetadataExtensionPatch {
        patch_id: "ext.sales_order_zone".to_owned(),
        owner_module: "ext".to_owned(),
        target_entity: "enterprise.sales_order".to_owned(),
        priority: 10,
        add_fields: vec![field_text("delivery_zone", "Delivery Zone", 40, false)],
        add_tabular_sections: Vec::new(),
        add_dimensions: Vec::new(),
        add_commands: Vec::new(),
        add_validation_rules: Vec::new(),
    };

    let built = AifinaModuleBuilder::new("vendor.ext_meta", "1.0.0")
        .name("External Metadata Extension")
        .trust_tier(TrustTier::Verified)
        .ability(
            "ext.vendor_group.read",
            AbilityWriteTier::Read,
            AbilitySensitivity::Internal,
            false,
            false,
            "Read vendor groups",
        )
        .ability(
            "ext.vendor_group.write",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            false,
            false,
            "Write vendor groups",
        )
        .ability(
            "ext.vendor_group.delete",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            false,
            false,
            "Delete vendor groups",
        )
        .ability(
            "ext.vendor_group.read_secret",
            AbilityWriteTier::Read,
            AbilitySensitivity::Restricted,
            false,
            false,
            "Read sensitive tax note",
        )
        .catalog(vendor_group)
        .accumulation_register(claim_reg)
        .document(goods_claim)
        .report(report)
        .print_template(print_tpl)
        .patch_metadata(patch)
        .build()?;
    Ok(Arc::new(built))
}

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

async fn send_json(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value, axum::http::HeaderMap), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, val, headers))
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
                json!({"code": "SO-1", "title": "Order 1", "fields": {"delivery_zone": "NORTH"}})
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

    // Document create -> validate -> post (with accumulationDeltas) -> unpost
    let (st_d, doc_c, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/objects/ext.goods_claim")
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "meta-e2e-claim-create")
            .body(Body::from(
                json!({
                    "economicDate": "2026-06-01",
                    "fields": { "vendor": "ACME", "title": "Claim 1" },
                    "lines": [{ "sku": "SKU-1", "qty": 1000000, "amount": 50000 }]
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st_d, StatusCode::CREATED);
    let doc_id = doc_c["data"]["id"]
        .as_str()
        .ok_or("missing doc id")?
        .to_owned();

    let ctx = TenantCtx {
        tenant_id: owner.tenant_id.clone(),
        org_id: owner.org_id.clone(),
        actor_id: owner.actor_id.clone(),
        actor_kind: owner.actor_kind,
        session_id: owner.session_id.clone(),
        active_role_id: owner.active_role_id.clone(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    };
    let object_url = format!("/api/v1/sdk/objects/ext.goods_claim/{doc_id}");
    let post_url = format!("/api/v1/sdk/documents/ext.goods_claim/{doc_id}/post");
    let wrong_kind = format!("/api/v1/sdk/documents/enterprise.sales_order/{doc_id}/post");
    let request = |method: &str, uri: &str, key: &str, body: Value| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {owner_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", format!("meta-e2e-claim-{key}"))
            .body(Body::from(body.to_string()))
    };
    let invalid = StatusCode::BAD_REQUEST;
    let conflict = StatusCode::CONFLICT;
    let version = json!({"expectedVersion": 1});
    let illegal = json!({"expectedVersion": 1, "expectedStatus": "draft"});
    for (method, uri, key, body, expected) in [
        ("PATCH", &object_url, "missing", json!({}), invalid),
        ("DELETE", &object_url, "unversioned", json!({}), invalid),
        (
            "POST",
            &post_url,
            "zero",
            json!({"expectedVersion": 0}),
            invalid,
        ),
        ("POST", &post_url, "draft", version.clone(), conflict),
        ("POST", &post_url, "illegal", illegal, conflict),
        (
            "POST",
            &wrong_kind,
            "wrong-kind",
            version,
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, problem, _) = send_json(&app, request(method, uri, key, body)?).await?;
        assert_eq!(status, expected, "{key}: {problem}");
    }
    let validated = state
        .sdk_runtime
        .host
        .documents()
        .ok_or("missing DocumentStorePort")?
        .transition_status(
            &ctx,
            DocumentStatusTransition {
                document_id: doc_id.parse()?,
                expected_status: DocumentStatus::Draft,
                expected_version: 1,
                next_status: DocumentStatus::Validated,
            },
        )
        .await?;
    assert_eq!(validated.version, 2);

    let delta = aifina_sdk::aifina_sdk_workflow::AccumulationDelta {
        register_key: "ext.claim_balance".to_owned(),
        sign: aifina_sdk::aifina_sdk_workflow::RegisterSign::Receipt,
        dimensions: BTreeMap::from([("vendor".to_owned(), "ACME".to_owned())]),
        money_deltas: BTreeMap::from([(
            "amount".to_owned(),
            Money::new(50_000, CurrencyCode::RUB)?,
        )]),
        qty_deltas: BTreeMap::from([("qty".to_owned(), aifina_core::QtyMicro(1_000_000))]),
    };
    let post_body = json!({
        "expectedVersion": 2,
        "economicDate": "2026-06-01",
        "accumulationDeltas": [delta]
    });
    let (st_post, post_val, _) =
        send_json(&app, request("POST", &post_url, "post", post_body)?).await?;
    assert_eq!(st_post, StatusCode::OK, "post failed: {post_val}");

    let accum = state
        .sdk_runtime
        .host
        .services()
        .resolve::<dyn aifina_sdk::aifina_sdk_domain::AccumulationRegisterPort>()
        .ok_or("missing AccumulationRegisterPort")?;
    let bal = accum
        .query_balances(
            &ctx,
            AccumulationBalanceQuery {
                register_key: "ext.claim_balance".to_owned(),
                as_of: aifina_core::BusinessDate::parse("2026-06-30")?,
                dimension_filter: BTreeMap::from([("vendor".to_owned(), "ACME".to_owned())]),
            },
        )
        .await?;
    assert_eq!(
        bal[0].money_balances.get("amount"),
        Some(&Money::new(50_000, CurrencyCode::RUB)?)
    );

    assert_eq!(post_val["data"]["document"]["version"], 3);
    let delete_url = format!("{object_url}?expectedVersion=3");
    for (method, uri) in [("PATCH", &object_url), ("DELETE", &delete_url)] {
        let req = request(method, uri, method, json!({"expectedVersion": 3}))?;
        let (status, problem, _) = send_json(&app, req).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "aifina.documents.immutable");
    }
    let unpost_url = format!("/api/v1/sdk/documents/ext.goods_claim/{doc_id}/unpost");
    let body = json!({"expectedVersion": 3, "reversalDate": "2026-06-02"});
    let (st_unpost, unposted, _) =
        send_json(&app, request("POST", &unpost_url, "unpost", body)?).await?;
    assert_eq!(st_unpost, StatusCode::OK);
    assert_eq!(unposted["data"]["document"]["version"], 4);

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
    drop(accum);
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

    let org_a = state.default_org_id.clone();
    let org_b = OrgId::from_parts(1_700_000_000_000, 0, 222);
    let user_a = session_for(org_a.clone(), 1, 1);
    let user_b = session_for(org_b.clone(), 2, 1);
    let jwt_a = make_jwt(&state, &user_a);
    let jwt_b = make_jwt(&state, &user_b);
    let app = build_router(Arc::clone(&state));

    let (st_a, created, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/objects/enterprise.sales_order")
            .header(header::AUTHORIZATION, format!("Bearer {jwt_a}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "pg19-meta-so-0001")
            .body(Body::from(json!({"code": "SO-PG-1", "title": "PG Order", "fields": {"delivery_zone": "NORTH"}}).to_string()))?,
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
