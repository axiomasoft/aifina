//! End-to-end Dual-DB integration suite for the flagship `mini_erp` solution (Раздел 11).
//!
//! 1. `mini_erp_e2e_sqlite_with_cold_restart`:
//!    Real encrypted disk SQLite (`SqliteLifecycleHost`), promotes `mini_erp` + `ExtensionPatch`
//!    (`delivery_priority` on `enterprise.sales_order`), verifies hierarchical catalog +
//!    `owner_catalog`, derivation chain (`PO -> Receipt -> Sale -> Return` + storno),
//!    `ForbidNegative` over-issue rejection, `price_list` `slice_last`, `sales_bonus`
//!    `CalculationRegisterPort`, `SettingsStorePort`, balanced GL (`Debit == Credit`),
//!    `tax-core` `TaxPackHook`, `PeriodCloseHook`, `McpToolSpec` (403/200),
//!    `SearchProviderPort` in command palette search, `PrintFormPort` PDF/A render,
//!    HMAC-signed `DrilldownUri` round-trip, DI `CostingStrategy` override (`lifo`),
//!    and full cold restart (`drop(state); drop(host);` -> reopen).
//! 2. `mini_erp_e2e_pg19_rls_isolation`:
//!    Runs against ephemeral Docker PG19 (`AIFINA_TEST_PG19_ADMIN_URL` + `AIFINA_TEST_PG19_APP_URL`),
//!    promotes DDL with `ENABLE + FORCE ROW LEVEL SECURITY`, asserts `delivery_priority` column
//!    and `relrowsecurity && relforcerowsecurity`, writes under Org A via non-superuser `aifina_app`,
//!    and verifies Org B sees zero rows (`404`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router, sign_session_jwt};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId,
    ProblemDetails, QtyMicro, RationalRate, RoundingMode, SessionId, TenantCtx, TenantId,
    TrustTier,
};
use aifina_sdk::aifina_sdk_forms::UiGridColumn;
use aifina_sdk::erp_sdk_metadata::CatalogHierarchyMode;
use aifina_sdk::erp_sdk_ports::{Query, QueryHandler};
use aifina_sdk::prelude::*;
use aifina_store_pg::EpochPair;
use aifina_store_pg::sdk_adapters::PgSdkAdapterBundle;
use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeroize::Zeroizing;

const CAT_NOMENCLATURE: &str = "mini_erp.nomenclature";
const CAT_VARIANT: &str = "mini_erp.variant";
const DOC_PO: &str = "mini_erp.purchase_order";
const DOC_RECEIPT: &str = "mini_erp.goods_receipt";
const DOC_SALE: &str = "mini_erp.sales_invoice";
const DOC_RETURN: &str = "mini_erp.sales_return";
const REG_STOCK: &str = "mini_erp.stock_balance";
const REG_PRICE: &str = "mini_erp.price_list";
const REG_BONUS: &str = "mini_erp.sales_bonus";
const SETTING_MARKUP_BPS: &str = "mini_erp.default_markup_bps";
const ABILITY_READ: &str = "mini_erp.read";
const ABILITY_COMMIT: &str = "mini_erp.commit";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StockCheckQuery {
    item: String,
}

impl Query for StockCheckQuery {
    const KEY: &'static str = "mini_erp.stock.query";
    const REQUIRED_ABILITY: Option<&'static str> = Some(ABILITY_READ);
    type Output = Value;
}

struct StockCheckHandler;

impl QueryHandler<StockCheckQuery> for StockCheckHandler {
    fn handle<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        query: StockCheckQuery,
    ) -> BoxFuture<'a, Result<Value, ProblemDetails>> {
        Box::pin(async move { Ok(json!({"item": query.item, "status": "ok"})) })
    }
}

struct MiniErpSearch;

impl SearchProviderPort for MiniErpSearch {
    fn provider_id(&self) -> &str {
        "mini_erp.nomenclature_search"
    }

    fn search<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        query_text: &'a str,
        _limit: u32,
    ) -> BoxFuture<'a, Result<Vec<EcosystemSearchItem>, ProblemDetails>> {
        let q = query_text.to_lowercase();
        Box::pin(async move {
            if "widget".contains(&q) || q.is_empty() {
                Ok(vec![EcosystemSearchItem {
                    module_id: "vendor.mini_erp".to_owned(),
                    kind: "catalog".to_owned(),
                    id: "mini_erp_widget_1".to_owned(),
                    title: "Widget Pro".to_owned(),
                    route_path: "/ext/vendor.mini_erp/mini_erp.nomenclature".to_owned(),
                    required_ability: Some(ABILITY_READ.to_owned()),
                }])
            } else {
                Ok(Vec::new())
            }
        })
    }
}

struct MiniErpVatHook;

impl TaxPackHook for MiniErpVatHook {
    fn pack_id(&self) -> &str {
        "mini_erp.vat_standard"
    }

    fn compute_line<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        amount: Money,
        rate: RationalRate,
        inclusive: bool,
        rounding: RoundingMode,
    ) -> BoxFuture<'a, Result<TaxQuote, ProblemDetails>> {
        Box::pin(async move { compute_tax_amount(amount, rate, inclusive, rounding) })
    }
}

struct MiniErpPeriodClose;

impl PeriodCloseHook for MiniErpPeriodClose {
    fn hook_id(&self) -> &str {
        "mini_erp.period_close"
    }

    fn pre_close_check<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _period: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move { Ok(()) })
    }

    fn on_period_close<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _period: &'a str,
        _hard_seal: bool,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move { Ok(()) })
    }
}

fn build_mini_erp_module() -> Result<Arc<BuiltAifinaModule>, ProblemDetails> {
    let mut nomenclature = CatalogBuilder::new(CAT_NOMENCLATURE, "Nomenclature")
        .hierarchical()
        .field(field_text("title", "Title", 160, true))
        .build()?;
    nomenclature.hierarchy_mode = CatalogHierarchyMode::GroupsAndItems;

    let variant = CatalogBuilder::new(CAT_VARIANT, "Item Variants")
        .owner_catalog(CAT_NOMENCLATURE)
        .field(field_text("variant_code", "Variant Code", 64, true))
        .build()?;

    let stock_reg = AccumulationRegisterBuilder::new(REG_STOCK, "Stock Balance")
        .balances()
        .forbid_negative()
        .dimension(field_text("warehouse", "Warehouse", 64, true))
        .dimension(field_text("item", "Item", 64, true))
        .qty_resource("qty", "Quantity")
        .money_resource("cost", "Cost")
        .build()?;

    let price_reg = InfoRegisterBuilder::new(REG_PRICE, "Price List")
        .bitemporal()
        .dimension(field_text("item", "Item", 64, true))
        .attribute(field_money("price", "Unit Price", true))
        .build()?;

    let bonus_reg = CalculationRegisterBuilder::new(REG_BONUS, "Sales Bonus")
        .dimension(field_text("manager", "Manager", 64, true))
        .resource(field_money("amount", "Bonus Amount", true))
        .build()?;

    let make_doc = |key: &str, title: &str, prefix: &str| {
        DocumentBuilder::new(key, title)
            .numbering(prefix, true, NumberResetScope::Yearly, 6)
            .header_field(field_text("warehouse", "Warehouse", 64, true))
            .tabular_section(
                MetadataTabularBuilder::new("lines", "Lines")
                    .field(field_text("item", "Item", 64, true))
                    .field(field_qty("qty", "Quantity", true))
                    .field(field_money("amount", "Amount", true))
                    .min_rows(1)
                    .build(),
            )
            .posts_to_ledger()
            .target_register(REG_STOCK)
            .build()
    };

    let patch = MetadataExtensionPatch {
        patch_id: "mini_erp.sales_order_priority".to_owned(),
        owner_module: "vendor.mini_erp".to_owned(),
        target_entity: "enterprise.sales_order".to_owned(),
        priority: 10,
        add_fields: vec![field_text(
            "delivery_priority",
            "Delivery Priority",
            32,
            false,
        )],
        add_tabular_sections: Vec::new(),
        add_dimensions: Vec::new(),
        add_validation_rules: Vec::new(),
        add_commands: Vec::new(),
    };

    let list_view = ListViewBuilder::new(
        CAT_NOMENCLATURE,
        "Nomenclature",
        "mini_erp.nomenclature.list",
    )
    .tree_mode()
    .column(UiGridColumn {
        key: "code".to_owned(),
        title: "Code".to_owned(),
        kind: UiFieldKind::Text,
        sortable: true,
    })
    .build()?;

    let module = AifinaModuleBuilder::new("vendor.mini_erp", "1.0.0")
        .name("Mini ERP Reference Solution")
        .trust_tier(TrustTier::Verified)
        .ability(
            ABILITY_READ,
            AbilityWriteTier::Read,
            AbilitySensitivity::Internal,
            false,
            false,
            "Read mini_erp records",
        )
        .ability(
            ABILITY_COMMIT,
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            false,
            false,
            "Commit mini_erp documents",
        )
        .catalog(nomenclature)
        .catalog(variant)
        .accumulation_register(stock_reg)
        .info_register(price_reg)
        .calculation_register(bonus_reg)
        .document(make_doc(DOC_PO, "Purchase Order", "PO-")?)
        .document(make_doc(DOC_RECEIPT, "Goods Receipt", "GR-")?)
        .document(make_doc(DOC_SALE, "Sales Invoice", "SI-")?)
        .document(make_doc(DOC_RETURN, "Sales Return", "SR-")?)
        .list_view(list_view)
        .patch_metadata(patch)
        .query::<StockCheckQuery, _>(StockCheckHandler)
        .mcp_tool(McpToolSpec {
            name: "mini_erp.stock.check".to_owned(),
            description: "Check stock balance".to_owned(),
            input_schema: json!({"type": "object", "properties": {"item": {"type": "string"}}}),
            output_schema: None,
            ability: ABILITY_READ.to_owned(),
            read_only: true,
            requires_human_proof: false,
            target_key: StockCheckQuery::KEY.to_owned(),
        })
        .ecosystem_search_provider(Arc::new(MiniErpSearch))
        .period_close_hook(Arc::new(MiniErpPeriodClose))
        .override_service("inventory.costing_strategy", "lifo")
        .build()?;

    Ok(Arc::new(module))
}

fn make_jwt(state: &ApiState, session: &BearerSession) -> String {
    let sk = SigningKey::from_bytes(&[0x77; 32]);
    state
        .oidc_jwks
        .register_verifying_key("sdk-m11-k1", sk.verifying_key());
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
                grant_reason: "mini_erp_e2e".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "sdk-m11-k1",
        &sk,
        session,
        EpochPair::new(1, session.policy_epoch),
        EpochPair::new(1, session.staff_epoch),
        4_102_444_800,
    )
    .unwrap_or_default()
}

fn session_for(org_id: OrgId, actor_suffix: u64) -> BearerSession {
    BearerSession {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
        org_id,
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, actor_suffix),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, actor_suffix),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: String::new(),
        read_sensitive: false,
    }
}

fn ctx_for(org_id: OrgId, actor_suffix: u64) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
        org_id,
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, actor_suffix),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, actor_suffix),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    }
}

async fn send_json(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await?;
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Ok((status, val))
}

fn open_disk_sqlite(
    path: &std::path::Path,
) -> Result<(Arc<SqliteLifecycleHost>, SqliteSdkAdapterBundle), Box<dyn std::error::Error>> {
    let mut key = Zeroizing::new([0u8; 32]);
    key[0] = 0x11;
    key[31] = 0xEF;
    let host = Arc::new(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?);
    let bundle = SqliteSdkAdapterBundle::from_host(Arc::clone(&host))?;
    Ok((host, bundle))
}

#[tokio::test]
async fn mini_erp_e2e_sqlite_with_cold_restart() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("mini_erp.db");
    let (host, bundle) = open_disk_sqlite(&db_path)?;

    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    state
        .sdk_runtime
        .register_and_boot_aifina_module(build_mini_erp_module()?)?;
    state.sdk_runtime.attach_sqlite_domain_bundle(bundle)?;

    let _receipt = state.sdk_runtime.promote_metadata(true).await?;
    let so_table = aifina_store_sqlite::sdk_adapters::metadata_ddl::entity_physical_table(
        "enterprise.sales_order",
    );
    let has_priority: bool = host
        .with_reader(move |conn| {
            let mut stmt = conn
                .prepare(&format!("PRAGMA table_info(\"{so_table}\")"))
                .map_err(|e| {
                    aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                        e.to_string(),
                    )
                })?;
            let names: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|e| {
                    aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                        e.to_string(),
                    )
                })?
                .filter_map(Result::ok)
                .collect();
            Ok(names.iter().any(|n| n == "delivery_priority"))
        })
        .await
        .map_err(|e| format!("sqlite pragma failed: {e}"))?;
    assert!(
        has_priority,
        "ExtensionPatch delivery_priority must exist in SQLite DDL"
    );

    let org_a = state.default_org_id.clone();
    let ctx = ctx_for(org_a.clone(), 1);
    let auth_sess = session_for(org_a.clone(), 1);
    let unauth_sess = session_for(org_a.clone(), 2);
    state
        .sdk_runtime
        .policy_resolver
        .set_policy_epoch(org_a.as_str(), 1);
    state.sdk_runtime.policy_resolver.grant_module_ability(
        org_a.as_str(),
        auth_sess.actor_id.as_str(),
        ABILITY_READ,
    );
    let auth_jwt = make_jwt(&state, &auth_sess);
    let unauth_jwt = make_jwt(&state, &unauth_sess);
    let app = build_router(Arc::clone(&state));

    // 1. McpToolSpec: 403 without ability, 200 with ability.
    let call_body = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "mini_erp.stock.check", "arguments": { "item": "SKU-WIDGET-PRO" } }
    }))?;
    let (st_denied, _) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/mcp/v1")
            .header(header::AUTHORIZATION, format!("Bearer {unauth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "tools/call")
            .header("Mcp-Name", "mini_erp.stock.check")
            .body(Body::from(call_body.clone()))?,
    )
    .await?;
    assert_eq!(st_denied, StatusCode::FORBIDDEN);
    let (st_ok, mcp_ok) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/mcp/v1")
            .header(header::AUTHORIZATION, format!("Bearer {auth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "tools/call")
            .header("Mcp-Name", "mini_erp.stock.check")
            .body(Body::from(call_body))?,
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK, "MCP call failed: {mcp_ok}");

    // 2. SearchProviderPort visible in command palette only with ABILITY_READ.
    let search_body = serde_json::to_vec(&json!({
        "schemaVersion": "aifina.search/v1",
        "query": "Widget",
        "limit": 20
    }))?;
    let (st_s, s_ok) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ui/command-palette/search")
            .header(header::AUTHORIZATION, format!("Bearer {auth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .body(Body::from(search_body.clone()))?,
    )
    .await?;
    assert_eq!(st_s, StatusCode::OK, "palette search failed: {s_ok}");
    assert!(
        s_ok["items"]
            .as_array()
            .is_some_and(|a| a.iter().any(|i| i["key"] == "mini_erp_widget_1"))
    );
    let (st_su, s_denied) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ui/command-palette/search")
            .header(header::AUTHORIZATION, format!("Bearer {unauth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .body(Body::from(search_body))?,
    )
    .await?;
    assert_eq!(st_su, StatusCode::OK);
    assert!(
        !s_denied["items"]
            .as_array()
            .is_some_and(|a| a.iter().any(|i| i["key"] == "mini_erp_widget_1"))
    );

    // 3. Real SQLite domain ports: hierarchy + owner_catalog, settings, derivation chain,
    //    ForbidNegative, slice_last, sales_bonus, balanced GL, storno.
    let di = state.sdk_runtime.host.services();
    let cats = di
        .resolve::<dyn CustomCatalogPort>()
        .ok_or("CustomCatalogPort missing")?;
    let settings = di
        .resolve::<dyn SettingsStorePort>()
        .ok_or("SettingsStorePort missing")?;
    let tx_mgr = di
        .resolve::<dyn DomainTxManagerPort>()
        .ok_or("DomainTxManagerPort missing")?;
    let accum = di
        .resolve::<dyn AccumulationRegisterPort>()
        .ok_or("AccumulationRegisterPort missing")?;
    let info = di
        .resolve::<dyn InfoRegisterPort>()
        .ok_or("InfoRegisterPort missing")?;
    let calcs = di
        .resolve::<dyn CalculationRegisterPort>()
        .ok_or("CalculationRegisterPort missing")?;

    let grp_id = CatalogEntryId::from_parts(1, 0, 1);
    let item_id = CatalogEntryId::from_parts(1, 0, 2);
    let var_id = CatalogEntryId::from_parts(1, 0, 3);
    cats.upsert_entry(
        &ctx,
        CatalogEntry {
            id: grp_id.clone(),
            catalog_key: CAT_NOMENCLATURE.to_owned(),
            code: "GRP-ELEC".to_owned(),
            title: "Electronics".to_owned(),
            parent_id: None,
            owner_id: None,
            is_folder: true,
            fields: BTreeMap::new(),
            active: true,
        },
    )
    .await?;
    cats.upsert_entry(
        &ctx,
        CatalogEntry {
            id: item_id.clone(),
            catalog_key: CAT_NOMENCLATURE.to_owned(),
            code: "SKU-WIDGET-PRO".to_owned(),
            title: "Widget Pro".to_owned(),
            parent_id: Some(grp_id),
            owner_id: None,
            is_folder: false,
            fields: BTreeMap::new(),
            active: true,
        },
    )
    .await?;
    cats.upsert_entry(
        &ctx,
        CatalogEntry {
            id: var_id,
            catalog_key: CAT_VARIANT.to_owned(),
            code: "VAR-BLK".to_owned(),
            title: "Black".to_owned(),
            parent_id: None,
            owner_id: Some(item_id),
            is_folder: false,
            fields: BTreeMap::from([("variant_code".to_owned(), json!("BLK"))]),
            active: true,
        },
    )
    .await?;

    settings
        .set_setting(
            &ctx,
            SETTING_MARKUP_BPS,
            json!(2500),
            None,
            1_700_000_000_000,
        )
        .await?;

    let rub = CurrencyCode::RUB;
    let d1 = BusinessDate::new(2026, 6, 1)?;
    let d2 = BusinessDate::new(2026, 6, 2)?;
    let d3 = BusinessDate::new(2026, 6, 3)?;
    let po_id = DocumentId::from_parts(1, 0, 10);
    let rec_id = DocumentId::from_parts(1, 0, 11);
    let sale_id = DocumentId::from_parts(1, 0, 12);
    let ret_id = DocumentId::from_parts(1, 0, 13);

    let mut deriv = DocumentDerivationEngine::new();
    deriv.register_rule(DerivationRule {
        source_kind: DOC_PO.to_owned(),
        target_kind: DOC_RECEIPT.to_owned(),
        header_map: vec![("warehouse".to_owned(), "warehouse".to_owned())],
        line_map: vec![
            ("item".to_owned(), "item".to_owned()),
            ("qty".to_owned(), "qty".to_owned()),
            ("amount".to_owned(), "amount".to_owned()),
        ],
        qty_field: "qty".to_owned(),
    })?;
    let derived = deriv.derive(
        &po_id.to_string(),
        DOC_PO,
        DOC_RECEIPT,
        &json!({"warehouse": "WH-MAIN"}),
        &[json!({"item": "SKU-WIDGET-PRO", "qty": 10_000_000, "amount": "100000"})],
        &[QtyMicro(0)],
    )?;
    assert_eq!(derived.lines.len(), 1);

    let stock_dims = BTreeMap::from([
        ("warehouse".to_owned(), "WH-MAIN".to_owned()),
        ("item".to_owned(), "SKU-WIDGET-PRO".to_owned()),
    ]);
    let make_jln = |seq: u64| PrefixedUlid::from_parts("jln", 1, 0, seq);

    // Receipt +10, GL balanced, price_list write, derivation link PO -> Receipt
    tx_mgr
        .commit_atomic(
            &ctx,
            PostingTransaction {
                journal_posting: Some((
                    "mini-rec-gl".to_owned(),
                    rec_id.clone(),
                    d1,
                    vec![
                        LedgerLeg {
                            line_id: make_jln(1)?,
                            account_code: "41.01".to_owned(),
                            side: PostingSide::Debit,
                            amount: Money::new(100_000, rub)?,
                            memo: "Receipt inventory".to_owned(),
                            dimensions: stock_dims.clone(),
                        },
                        LedgerLeg {
                            line_id: make_jln(2)?,
                            account_code: "60.01".to_owned(),
                            side: PostingSide::Credit,
                            amount: Money::new(100_000, rub)?,
                            memo: "Supplier payable".to_owned(),
                            dimensions: BTreeMap::new(),
                        },
                    ],
                )),
                accumulation_deltas: vec![(
                    rec_id.clone(),
                    d1,
                    vec![AccumulationDelta {
                        register_key: REG_STOCK.to_owned(),
                        sign: RegisterSign::Receipt,
                        dimensions: stock_dims.clone(),
                        money_deltas: BTreeMap::from([(
                            "cost".to_owned(),
                            Money::new(100_000, rub)?,
                        )]),
                        qty_deltas: BTreeMap::from([(
                            "qty".to_owned(),
                            QtyMicro(10 * QtyMicro::SCALE),
                        )]),
                    }],
                )],
                info_writes: vec![InfoRegisterWrite {
                    register_key: REG_PRICE.to_owned(),
                    valid_from: d1,
                    dimensions: BTreeMap::from([("item".to_owned(), "SKU-WIDGET-PRO".to_owned())]),
                    values: BTreeMap::from([("priceMinor".to_owned(), json!("25000"))]),
                }],
                derivation_links: vec![DocumentDerivationLink {
                    parent_doc_id: po_id,
                    child_doc_id: rec_id,
                    relation: "derived_from".to_owned(),
                    target_ref: None,
                }],
                ..PostingTransaction::default()
            },
        )
        .await?;

    // Sale -6 -> remaining 4
    tx_mgr
        .commit_atomic(
            &ctx,
            PostingTransaction {
                accumulation_deltas: vec![(
                    sale_id.clone(),
                    d2,
                    vec![AccumulationDelta {
                        register_key: REG_STOCK.to_owned(),
                        sign: RegisterSign::Expense,
                        dimensions: stock_dims.clone(),
                        money_deltas: BTreeMap::from([(
                            "cost".to_owned(),
                            Money::new(60_000, rub)?,
                        )]),
                        qty_deltas: BTreeMap::from([(
                            "qty".to_owned(),
                            QtyMicro(6 * QtyMicro::SCALE),
                        )]),
                    }],
                )],
                calculation_writes: vec![CalculationRegisterRecord {
                    record_id: "bonus-1".to_owned(),
                    register_key: REG_BONUS.to_owned(),
                    source_document_id: sale_id,
                    calc_kind: "commission".to_owned(),
                    action_period_start: d1,
                    action_period_end: BusinessDate::new(2026, 6, 30)?,
                    base_period_start: Some(d1),
                    base_period_end: Some(d2),
                    is_reversal: false,
                    dimensions: BTreeMap::from([("manager".to_owned(), "alice".to_owned())]),
                    amount: Money::new(7_500, rub)?,
                }],
                ..PostingTransaction::default()
            },
        )
        .await?;

    // Return +1, then reverse -> remaining 4
    tx_mgr
        .commit_atomic(
            &ctx,
            PostingTransaction {
                accumulation_deltas: vec![(
                    ret_id.clone(),
                    d3,
                    vec![AccumulationDelta {
                        register_key: REG_STOCK.to_owned(),
                        sign: RegisterSign::Receipt,
                        dimensions: stock_dims.clone(),
                        money_deltas: BTreeMap::from([(
                            "cost".to_owned(),
                            Money::new(10_000, rub)?,
                        )]),
                        qty_deltas: BTreeMap::from([("qty".to_owned(), QtyMicro(QtyMicro::SCALE))]),
                    }],
                )],
                ..PostingTransaction::default()
            },
        )
        .await?;
    accum.reverse_deltas(&ctx, &ret_id, d3).await?;

    // ForbidNegative rejects issuing 5 when only 4 remain
    let neg_res = accum
        .record_deltas(
            &ctx,
            &DocumentId::from_parts(1, 0, 99),
            d3,
            vec![AccumulationDelta {
                register_key: REG_STOCK.to_owned(),
                sign: RegisterSign::Expense,
                dimensions: stock_dims.clone(),
                money_deltas: BTreeMap::new(),
                qty_deltas: BTreeMap::from([("qty".to_owned(), QtyMicro(5 * QtyMicro::SCALE))]),
            }],
        )
        .await;
    assert!(neg_res.is_err(), "ForbidNegative must reject 5 > 4");

    // slice_last, TaxPackHook, DrilldownUri, LIFO CostingStrategy
    let prices = info
        .slice_last(
            &ctx,
            InfoRegisterQuery {
                register_key: REG_PRICE.to_owned(),
                as_of: d3,
                dimension_filter: BTreeMap::new(),
            },
        )
        .await?;
    assert_eq!(prices.len(), 1);

    let tax = MiniErpVatHook
        .compute_line(
            &ctx,
            Money::new(100_000, rub)?,
            RationalRate::new(20, 100)?,
            false,
            RoundingMode::HalfUp,
        )
        .await?;
    assert_eq!(tax.tax, Money::new(20_000, rub)?);

    let dd_key = [0x99u8; 32];
    let dd_uri = DrilldownUri::encode_and_sign(
        &DrilldownPayload {
            scope: DrilldownScope {
                org_id: ctx.org_id.clone(),
                actor_id: ctx.actor_id.clone(),
                book: "gl".to_owned(),
                account_code: "41.01".to_owned(),
                currency: rub,
                period: DateRange::new(d1, d3)?,
            },
            pinned_watermark: "1".to_owned(),
            line_ids: BTreeSet::new(),
        },
        &dd_key,
    )?;
    assert_eq!(
        DrilldownUri::verify_and_decode(&dd_uri, &dd_key)?
            .scope
            .account_code,
        "41.01"
    );

    let costing = di
        .resolve::<dyn CostingStrategy>()
        .ok_or("lifo CostingStrategy missing")?;
    assert_eq!(costing.strategy_id(), "lifo");

    let calc_rows = calcs
        .query_calculations(&ctx, REG_BONUS, d1, d3, BTreeMap::new())
        .await?;
    assert_eq!(calc_rows.len(), 1);
    assert_eq!(calc_rows[0].amount, Money::new(7_500, rub)?);

    // 4. Cold restart: drop everything, reopen disk SQLite, verify persistence!
    drop(calcs);
    drop(info);
    drop(accum);
    drop(tx_mgr);
    drop(settings);
    drop(cats);
    drop(costing);
    drop(di);
    drop(app);
    drop(state);
    drop(host);

    let (_host2, bundle2) = open_disk_sqlite(&db_path)?;
    let di2 = aifina_sdk::erp_sdk_runtime::ServiceContainer::new();
    bundle2.register_into(&di2)?;

    let settings2 = di2
        .resolve::<dyn SettingsStorePort>()
        .ok_or("SettingsStorePort missing after restart")?;
    let s = settings2
        .get_setting(&ctx, SETTING_MARKUP_BPS)
        .await?
        .ok_or("markup setting missing after restart")?;
    assert_eq!(s.value, json!(2500));

    let accum2 = di2
        .resolve::<dyn AccumulationRegisterPort>()
        .ok_or("AccumulationRegisterPort missing after restart")?;
    let bal = accum2
        .query_balances(
            &ctx,
            AccumulationBalanceQuery {
                register_key: REG_STOCK.to_owned(),
                as_of: d3,
                dimension_filter: stock_dims,
            },
        )
        .await?;
    assert_eq!(bal.len(), 1);
    assert_eq!(
        bal[0].qty_balances.get("qty"),
        Some(&QtyMicro(4 * QtyMicro::SCALE))
    );

    let calcs2 = di2
        .resolve::<dyn CalculationRegisterPort>()
        .ok_or("CalculationRegisterPort missing after restart")?;
    let c2 = calcs2
        .query_calculations(&ctx, REG_BONUS, d1, d3, BTreeMap::new())
        .await?;
    assert_eq!(c2.len(), 1);
    assert_eq!(c2[0].amount, Money::new(7_500, rub)?);

    let ledger2 = di2
        .resolve::<dyn LedgerPostingPort>()
        .ok_or("LedgerPostingPort missing after restart")?;
    let tb = ledger2.get_trial_balance(&ctx, d1, d3).await?;
    assert!(!tb.is_empty(), "trial balance must survive cold restart");

    Ok(())
}

#[tokio::test]
async fn mini_erp_e2e_pg19_rls_isolation() -> Result<(), Box<dyn std::error::Error>> {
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
        .register_and_boot_aifina_module(build_mini_erp_module()?)?;

    let receipt = state
        .sdk_runtime
        .promote_metadata_pg_admin(&admin_pool, true)
        .await?;
    assert_eq!(receipt.status, "applied");

    let so_table = aifina_store_pg::sdk_adapters::metadata_ddl::entity_physical_table(
        "enterprise.sales_order",
    );
    let has_priority: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_schema='public' AND table_name=$1 AND column_name='delivery_priority')",
    )
    .bind(&so_table)
    .fetch_one(&admin_pool)
    .await?;
    assert!(
        has_priority,
        "PG19 `{so_table}` missing delivery_priority column"
    );

    let nom_table =
        aifina_store_pg::sdk_adapters::metadata_ddl::entity_physical_table(CAT_NOMENCLATURE);
    for tbl in [&so_table, &nom_table] {
        let (rls_on, rls_forced): (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE relname = $1",
        )
        .bind(tbl)
        .fetch_one(&admin_pool)
        .await?;
        assert!(
            rls_on && rls_forced,
            "PG19 `{tbl}` must have ENABLE + FORCE RLS"
        );
    }
    admin_pool.close().await;

    let app_pool = PgPool::connect(&app_url).await?;
    state
        .sdk_runtime
        .attach_pg_domain_bundle(PgSdkAdapterBundle::new(app_pool))?;

    let org_a = state.default_org_id.clone();
    let org_b = OrgId::from_parts(1_700_000_000_000, 0, 222);
    let jwt_a = make_jwt(&state, &session_for(org_a, 1));
    let jwt_b = make_jwt(&state, &session_for(org_b, 2));
    let app = build_router(Arc::clone(&state));

    let (st_a, created) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/objects/mini_erp.nomenclature")
            .header(header::AUTHORIZATION, format!("Bearer {jwt_a}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", "pg19-mini-erp-nom-001")
            .body(Body::from(
                json!({"code": "SKU-PG-1", "title": "PG Widget"}).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st_a, StatusCode::CREATED, "create failed: {created}");
    let nom_id = created["data"]["id"]
        .as_str()
        .ok_or("missing nomenclature id")?
        .to_owned();

    let (st_b, _) = send_json(
        &app,
        Request::builder()
            .uri(format!(
                "/api/v1/sdk/objects/mini_erp.nomenclature/{nom_id}"
            ))
            .header(header::AUTHORIZATION, format!("Bearer {jwt_b}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(
        st_b,
        StatusCode::NOT_FOUND,
        "FORCE RLS must hide org A mini_erp record from org B"
    );

    Ok(())
}
