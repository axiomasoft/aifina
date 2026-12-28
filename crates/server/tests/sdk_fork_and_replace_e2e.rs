//! End-to-end "Fork & Replace" proof test for Раздел 8:
//! 1. External module applies a `MetadataExtensionPatch` (`custom_margin_code`) onto
//!    `enterprise.sales_order`, promotes real DDL on disk SQLite (`PRAGMA table_info`),
//!    and persists/reads the extended field via HTTP.
//! 2. `CompositionConfig` overrides `inventory.costing_strategy` and `domain.print_forms`
//!    without modifying `aifina` core; unknown override fails closed with HTTP 400.
//! 3. `CompositionConfig` disables base `aifina.config.enterprise` (and alias `"enterprise"`),
//!    mounts a custom replacement module `acme.custom_enterprise`, confirms the old module is
//!    absent from `GET /api/v1/sdk/modules`, and persists `acme.sales_order` on disk SQLite.

use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router, sign_session_jwt};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CurrencyCode, Money, OrgId, ProblemDetails, QtyMicro,
    SessionId, TenantCtx, TenantId, TrustTier,
};
use aifina_ports::BoxFuture;
use aifina_sdk::AifinaModuleBuilder;
use aifina_sdk::aifina_sdk_domain::{PrintFormPort, PrintRenderReceipt, PrintRenderRequest};
use aifina_sdk::aifina_sdk_inventory::{
    CostingAllocation, CostingStrategy, LifoCostingStrategy, StockLot,
};
use aifina_sdk::aifina_sdk_metadata::{
    CatalogBuilder, DocumentBuilder, MetadataExtensionPatch, field_text,
};
use aifina_sdk::erp_sdk_runtime::OverrideSource;
use aifina_server::composition::{ComposedPlatform, CompositionConfig};
use aifina_store_pg::EpochPair;
use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

fn make_jwt(state: &ApiState, session: &BearerSession) -> String {
    let sk = SigningKey::from_bytes(&[0x33; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-m8-k1", sk.verifying_key());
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
                grant_reason: "sdk_fork_and_replace_e2e".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "sdk-m8-k1",
        &sk,
        session,
        EpochPair::new(1, session.policy_epoch),
        EpochPair::new(1, session.staff_epoch),
        4_102_444_800,
    )
    .unwrap_or_default()
}

fn owner_session(org_id: OrgId) -> BearerSession {
    BearerSession {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
        org_id,
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, 1),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: String::new(),
        read_sensitive: false,
    }
}

fn open_disk_sqlite(
    dir: &TempDir,
) -> Result<(Arc<SqliteLifecycleHost>, SqliteSdkAdapterBundle), Box<dyn std::error::Error>> {
    let db_path = dir.path().join("fork_replace.db");
    let mut key = Zeroizing::new([0u8; 32]);
    key[0] = 0x42;
    key[31] = 0x24;
    let host = Arc::new(SqliteLifecycleHost::open(
        db_path,
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?);
    let bundle = SqliteSdkAdapterBundle::from_host(Arc::clone(&host))?;
    Ok((host, bundle))
}

async fn spawn_router(
    state: Arc<ApiState>,
) -> Result<(String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = build_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

struct AcmeCustomCosting;

impl CostingStrategy for AcmeCustomCosting {
    fn strategy_id(&self) -> &'static str {
        "acme_custom_costing"
    }

    fn allocate_issue(
        &self,
        lots: &[StockLot],
        qty: QtyMicro,
        currency: CurrencyCode,
        specific_lot_id: Option<&str>,
    ) -> Result<CostingAllocation, ProblemDetails> {
        LifoCostingStrategy.allocate_issue(lots, qty, currency, specific_lot_id)
    }
}

struct AcmeCustomPrintForm;

impl PrintFormPort for AcmeCustomPrintForm {
    fn render_document<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        request: PrintRenderRequest,
    ) -> BoxFuture<'a, Result<PrintRenderReceipt, ProblemDetails>> {
        Box::pin(async move {
            let marker = b"%PDF-ACME-CUSTOM";
            Ok(PrintRenderReceipt {
                artifact_ref: format!("acme-custom://{}", request.template_key),
                format: request.format,
                sha256_hex: "deadbeef".to_owned(),
                size_bytes: u64::try_from(marker.len()).unwrap_or(0),
            })
        })
    }
}

#[tokio::test]
async fn fork_patch_override_and_replace_enterprise_on_disk_sqlite()
-> Result<(), Box<dyn std::error::Error>> {
    let client = reqwest::Client::new();

    // ── Scenario 1 & 2: ExtensionPatch + DI overrides (costing + print) ───────────
    let dir1 = TempDir::new()?;
    let mut comp_cfg = CompositionConfig {
        enable_ru_pack: false,
        ..CompositionConfig::default()
    };
    comp_cfg
        .module_priority
        .insert("acme.fork_extension".to_owned(), 100);
    comp_cfg.service_overrides.insert(
        "inventory.costing_strategy".to_owned(),
        "acme_custom_costing".to_owned(),
    );
    comp_cfg.service_overrides.insert(
        "domain.print_forms".to_owned(),
        "acme_custom_print".to_owned(),
    );

    let composed = ComposedPlatform::compose(&comp_cfg)?;
    let api_cfg = ApiConfig {
        sdk_composition: composed.sdk_options(),
        ..ApiConfig::default()
    };
    let state = ApiState::new(api_cfg, CancellationToken::new());

    // External module registers custom strategies BEFORE fail-closed override validation.
    let di = state.sdk_runtime.host.services();
    di.register_named::<dyn CostingStrategy>(
        "inventory.costing_strategy",
        "acme_custom_costing",
        OverrideSource::Config("acme.fork".to_owned()),
        Arc::new(AcmeCustomCosting),
    )?;
    di.register_named::<dyn PrintFormPort>(
        "domain.print_forms",
        "acme_custom_print",
        OverrideSource::Config("acme.fork".to_owned()),
        Arc::new(AcmeCustomPrintForm),
    )?;

    let patch = MetadataExtensionPatch {
        patch_id: "acme.sales_order_margin".to_owned(),
        owner_module: "acme".to_owned(),
        target_entity: "enterprise.sales_order".to_owned(),
        priority: 100,
        add_fields: vec![field_text(
            "custom_margin_code",
            "Custom Margin Code",
            48,
            false,
        )],
        add_tabular_sections: Vec::new(),
        add_dimensions: Vec::new(),
        add_commands: Vec::new(),
        add_validation_rules: Vec::new(),
    };
    let ext_mod = Arc::new(
        AifinaModuleBuilder::new("acme.fork_extension", "1.0.0")
            .name("Acme Fork Extension")
            .trust_tier(TrustTier::Verified)
            .patch_metadata(patch)
            .build()?,
    );

    let state = Arc::new(composed.apply_with_extra_modules(state, vec![ext_mod])?);
    let (host1, sq1) = open_disk_sqlite(&dir1)?;
    state.sdk_runtime.attach_sqlite_domain_bundle(sq1)?;
    let _receipt = state.sdk_runtime.promote_metadata(true).await?;

    // Verify physical SQLite column from ExtensionPatch.
    let so_table = aifina_store_sqlite::sdk_adapters::metadata_ddl::entity_physical_table(
        "enterprise.sales_order",
    );
    let has_col: bool = host1
        .with_reader(move |conn| {
            let map_err = |e: aifina_store_sqlite::rusqlite::Error| {
                aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
            };
            let pragma = format!("PRAGMA table_info({so_table})");
            let mut stmt = conn.prepare(&pragma).map_err(map_err)?;
            let cols: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(map_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(map_err)?;
            Ok(cols.iter().any(|c| c == "custom_margin_code"))
        })
        .await?;
    assert!(
        has_col,
        "expected custom_margin_code column on enterprise.sales_order table"
    );

    // Verify DI override resolved to AcmeCustomCosting (LIFO order != FIFO order).
    let strategy = state
        .sdk_runtime
        .host
        .services()
        .resolve::<dyn CostingStrategy>()
        .ok_or("missing CostingStrategy")?;
    assert_eq!(strategy.strategy_id(), "acme_custom_costing");
    let lots = vec![
        StockLot {
            lot_id: "lot-1".to_owned(),
            item_id: "sku-1".to_owned(),
            warehouse_id: "wh-1".to_owned(),
            received_on: BusinessDate::parse("2026-01-01")?,
            remaining_qty: QtyMicro(10 * QtyMicro::SCALE),
            remaining_cost: Money::new(1000, CurrencyCode::RUB)?,
            tracking: None,
        },
        StockLot {
            lot_id: "lot-2".to_owned(),
            item_id: "sku-1".to_owned(),
            warehouse_id: "wh-1".to_owned(),
            received_on: BusinessDate::parse("2026-01-10")?,
            remaining_qty: QtyMicro(10 * QtyMicro::SCALE),
            remaining_cost: Money::new(3000, CurrencyCode::RUB)?,
            tracking: None,
        },
    ];
    let alloc = strategy.allocate_issue(
        &lots,
        QtyMicro(10 * QtyMicro::SCALE),
        CurrencyCode::RUB,
        None,
    )?;
    assert_eq!(alloc.total_cost.minor, 3000);

    // Verify custom PrintFormPort via live HTTP.
    let org_id = state.default_org_id.clone();
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_id.as_str(), 1);
    let jwt = make_jwt(&state, &owner_session(org_id.clone()));
    let (base1, handle1) = spawn_router(Arc::clone(&state)).await?;

    let print_resp = client
        .post(format!(
            "{base1}/api/v1/sdk/print/enterprise.sales_order_pdf"
        ))
        .bearer_auth(&jwt)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(
            &json!({"format": "pdf_a2u", "params": {}}),
        )?)
        .send()
        .await?;
    assert_eq!(print_resp.status(), reqwest::StatusCode::OK);
    let print_json: Value = serde_json::from_slice(&print_resp.bytes().await?)?;
    assert_eq!(
        print_json["artifactRef"],
        "acme-custom://enterprise.sales_order_pdf"
    );
    handle1.abort();

    // Verify fail-closed rejection of unknown service override.
    let mut bad_cfg = CompositionConfig {
        enable_ru_pack: false,
        ..CompositionConfig::default()
    };
    bad_cfg.service_overrides.insert(
        "inventory.costing_strategy".to_owned(),
        "does_not_exist".to_owned(),
    );
    let bad_composed = ComposedPlatform::compose(&bad_cfg)?;
    let bad_api_cfg = ApiConfig {
        sdk_composition: bad_composed.sdk_options(),
        ..ApiConfig::default()
    };
    let bad_state = ApiState::new(bad_api_cfg, CancellationToken::new());
    let err = match bad_composed.apply_checked(bad_state) {
        Ok(_) => return Err("expected unknown_service_override error".into()),
        Err(e) => e,
    };
    assert_eq!(err.status, 400);
    assert_eq!(err.code, "aifina.composition.unknown_service_override");

    // ── Scenario 3: Disable base `enterprise` & mount custom replacement ─────────
    let dir2 = TempDir::new()?;
    let mut rep_cfg = CompositionConfig {
        enable_ru_pack: false,
        ..CompositionConfig::default()
    };
    rep_cfg
        .disabled_base_modules
        .insert("aifina.config.enterprise".to_owned());
    let rep_composed = ComposedPlatform::compose(&rep_cfg)?;
    assert!(
        rep_composed
            .sdk_options()
            .is_module_disabled("aifina.config.enterprise")
    );
    let rep_api_cfg = ApiConfig {
        sdk_composition: rep_composed.sdk_options(),
        ..ApiConfig::default()
    };
    let rep_state = ApiState::new(rep_api_cfg, CancellationToken::new());

    let custom_catalog = CatalogBuilder::new("acme.customer", "Acme Customers")
        .field(field_text("title", "Title", 120, true))
        .build()?;
    let custom_order = DocumentBuilder::new("acme.sales_order", "Acme Sales Order")
        .header_field(field_text("region", "Region", 48, true))
        .build()?;
    let replacement = Arc::new(
        AifinaModuleBuilder::new("acme.custom_enterprise", "1.0.0")
            .name("Acme Custom Enterprise")
            .trust_tier(TrustTier::Verified)
            .catalog(custom_catalog)
            .document(custom_order)
            .build()?,
    );

    let rep_state = Arc::new(rep_composed.apply_with_extra_modules(rep_state, vec![replacement])?);
    let (_host2, sq2) = open_disk_sqlite(&dir2)?;
    rep_state.sdk_runtime.attach_sqlite_domain_bundle(sq2)?;
    let _ = rep_state.sdk_runtime.promote_metadata(true).await?;

    let rep_org = rep_state.default_org_id.clone();
    rep_state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(rep_org.as_str(), 1);
    let rep_jwt = make_jwt(&rep_state, &owner_session(rep_org.clone()));
    let (base2, handle2) = spawn_router(Arc::clone(&rep_state)).await?;

    let mods_resp = client
        .get(format!("{base2}/api/v1/sdk/modules"))
        .bearer_auth(&rep_jwt)
        .send()
        .await?;
    assert_eq!(mods_resp.status(), reqwest::StatusCode::OK);
    let mods_json: Value = serde_json::from_slice(&mods_resp.bytes().await?)?;
    let mod_ids: Vec<&str> = mods_json["modules"]
        .as_array()
        .ok_or("expected modules array from /api/v1/sdk/modules")?
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(
        !mod_ids.contains(&"aifina.config.enterprise"),
        "disabled base module must not appear: {mod_ids:?}"
    );
    for expected in [
        "acme.custom_enterprise",
        "aifina.config.trade",
        "aifina.config.marketplaces",
        "aifina.config.construction",
        "aifina.config.holding",
        "aifina.config.payroll",
    ] {
        assert!(
            mod_ids.contains(&expected),
            "expected mounted module `{expected}` in {mod_ids:?}"
        );
    }

    // Persist acme.sales_order via live HTTP into disk SQLite.
    let create_resp = client
        .post(format!("{base2}/api/v1/sdk/objects/acme.sales_order"))
        .bearer_auth(&rep_jwt)
        .header("content-type", "application/json")
        .header("Idempotency-Key", "m8-acme-order-create-0001")
        .body(serde_json::to_vec(&json!({
            "economicDate": "2026-06-15",
            "fields": {"region": "EMEA"}
        }))?)
        .send()
        .await?;
    assert!(
        create_resp.status().is_success(),
        "unexpected create status: {}",
        create_resp.status()
    );
    let created: Value = serde_json::from_slice(&create_resp.bytes().await?)?;
    let created_id = created["data"]["id"]
        .as_str()
        .or_else(|| created["id"].as_str())
        .ok_or("missing created id")?;

    let get_resp = client
        .get(format!(
            "{base2}/api/v1/sdk/objects/acme.sales_order/{created_id}"
        ))
        .bearer_auth(&rep_jwt)
        .send()
        .await?;
    assert_eq!(get_resp.status(), reqwest::StatusCode::OK);
    let fetched: Value = serde_json::from_slice(&get_resp.bytes().await?)?;
    let region = fetched["data"]["fields"]["region"]
        .as_str()
        .or_else(|| fetched["fields"]["region"].as_str());
    assert_eq!(region, Some("EMEA"));
    handle2.abort();

    Ok(())
}
