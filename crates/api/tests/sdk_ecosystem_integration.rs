//! Integration test proving all 5 Layer 3 ecosystem bridge channels of `aifina-sdk` on `aifina-api`:
//! 1. `McpToolSpec` visible in `/mcp/v1` `tools/list` + fail-closed `403` on missing ability.
//! 2. `HitlApprovalPort`, `PiiVaultPort` (real AEAD + tenant isolation + crypto-shredding), and
//!    `WormArchivePort` (retention hold + integrity & cross-tenant rejection).
//! 3. `SearchProviderPort` in `POST /api/v1/ui/command-palette/search` with ability filtering.
//! 4. `InboundWebhookHandler` at `POST /api/v1/sdk/webhooks/{module_id}/{hook_key}` with
//!    constant-time HMAC-SHA256 verification and `x-aifina-delivery-id` inbox deduplication.
//! 5. `DataImportSourcePort` + `OpeningBalanceLoaderPort` committing balanced entries through
//!    `LedgerPostingPort`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router, sign_session_jwt};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, ProblemDetails,
    SessionId, TenantCtx, TenantId, TrustTier,
};
use aifina_ports::BoxFuture;
use aifina_sdk::AifinaModuleBuilder;
use aifina_sdk::aifina_sdk_domain::{
    DataImportSourcePort, EcosystemSearchItem, HitlApprovalPort, HitlApprovalRequest,
    InboundWebhookHandler, InboundWebhookRequest, LedgerPostingPort, McpToolSpec,
    OpeningBalanceLine, OpeningBalanceLoaderPort, PiiVaultPort, SearchProviderPort,
    WormArchivePort,
};
use aifina_sdk::erp_sdk_ports::{AbilitySensitivity, AbilityWriteTier, Query, QueryHandler};
use aifina_store_pg::EpochPair;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use ed25519_dalek::SigningKey;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreditPingQuery {
    customer_code: String,
}

impl Query for CreditPingQuery {
    const KEY: &'static str = "acme.credit.ping_query";
    const REQUIRED_ABILITY: Option<&'static str> = Some("acme.credit.read");
    type Output = Value;
}

struct CreditPingHandler;

impl QueryHandler<CreditPingQuery> for CreditPingHandler {
    fn handle<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        query: CreditPingQuery,
    ) -> BoxFuture<'a, Result<Value, ProblemDetails>> {
        Box::pin(async move {
            Ok(json!({
                "customerCode": query.customer_code,
                "status": "ok",
            }))
        })
    }
}

struct EcoSearchProvider;

impl SearchProviderPort for EcoSearchProvider {
    fn provider_id(&self) -> &str {
        "acme.eco.search"
    }

    fn search<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _query_text: &'a str,
        _limit: u32,
    ) -> BoxFuture<'a, Result<Vec<EcosystemSearchItem>, ProblemDetails>> {
        Box::pin(async move {
            Ok(vec![
                EcosystemSearchItem {
                    module_id: "vendor.acme.eco".to_owned(),
                    kind: "document".to_owned(),
                    id: "eco_public_1".to_owned(),
                    title: "Public Credit Policy".to_owned(),
                    route_path: "/ext/vendor.acme.eco/public".to_owned(),
                    required_ability: None,
                },
                EcosystemSearchItem {
                    module_id: "vendor.acme.eco".to_owned(),
                    kind: "document".to_owned(),
                    id: "eco_secret_1".to_owned(),
                    title: "Restricted Risk Ledger".to_owned(),
                    route_path: "/ext/vendor.acme.eco/secret".to_owned(),
                    required_ability: Some("acme.secret.read".to_owned()),
                },
            ])
        })
    }
}

struct CountingWebhookHandler {
    calls: Arc<AtomicUsize>,
}

impl InboundWebhookHandler for CountingWebhookHandler {
    fn module_id(&self) -> &str {
        "vendor.acme.eco"
    }

    fn hook_key(&self) -> &str {
        "bank_notify"
    }

    fn handle<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        req: &'a InboundWebhookRequest,
    ) -> BoxFuture<'a, Result<Value, ProblemDetails>> {
        let calls = Arc::clone(&self.calls);
        let delivery = req.delivery_id.clone();
        Box::pin(async move {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(json!({ "accepted": true, "deliveryId": delivery, "callCount": n }))
        })
    }
}

struct JsonImportConnector;

impl DataImportSourcePort for JsonImportConnector {
    fn source_id(&self) -> &str {
        "acme.opening.json"
    }

    fn parse_opening_balances<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<OpeningBalanceLine>, ProblemDetails>> {
        let bytes = payload.to_vec();
        Box::pin(async move {
            serde_json::from_slice(&bytes).map_err(|e| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                    .with_status(422)
            })
        })
    }
}

fn make_jwt(state: &ApiState, session: &BearerSession) -> String {
    let sk = SigningKey::from_bytes(&[0x55; 32]);
    state
        .oidc_jwks
        .register_verifying_key("eco-test-k1", sk.verifying_key());
    let _ = state.authz.with_lock(|a| {
        a.staff_epochs
            .entry(session.actor_id.to_string())
            .or_insert(session.staff_epoch);
        let _ = a.registry.grant_role_to_user(
            aifina_authz::UserRoleAssignment {
                id: format!("asgn_{}", session.actor_id),
                org_id: session.org_id.clone(),
                user_id: session.actor_id.to_string(),
                role_id: aifina_authz::PersonaId::Owner.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: Some(4_102_444_800),
                granted_by: "system".into(),
                grant_reason: "sdk_ecosystem_integration".into(),
            },
            |_| Ok(()),
        );
        Ok(())
    });
    sign_session_jwt(
        "eco-test-k1",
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

fn sign_hmac_hex(secret: &[u8], body: &[u8]) -> String {
    let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
        return String::new();
    };
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

async fn send_json(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, json))
}

#[tokio::test]
async fn ecosystem_bridges_cover_all_five_dod_channels() -> Result<(), Box<dyn std::error::Error>> {
    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    #[cfg(not(feature = "test-support"))]
    state.sdk_runtime.attach_sqlite_domain_bundle(
        aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle::open_temp()?,
    )?;
    let org_a = state.default_org_id.clone();
    let org_b = OrgId::from_parts(1_700_000_000_000, 0, 2);

    let auth_sess = session_for(org_a.clone(), 10);
    let unauth_sess = session_for(org_a.clone(), 11);
    let auth_jwt = make_jwt(&state, &auth_sess);
    let unauth_jwt = make_jwt(&state, &unauth_sess);

    state.sdk_runtime.policy_resolver.grant_module_ability(
        org_a.as_str(),
        auth_sess.actor_id.as_str(),
        "acme.credit.read",
    );

    let wh_calls = Arc::new(AtomicUsize::new(0));
    let eco_mod = AifinaModuleBuilder::new("vendor.acme.eco", "1.0.0")
        .name("Acme Ecosystem Module")
        .trust_tier(TrustTier::Verified)
        .ability(
            "acme.credit.read",
            AbilityWriteTier::Read,
            AbilitySensitivity::Internal,
            false,
            false,
            "Read credit ping",
        )
        .ability(
            "acme.secret.read",
            AbilityWriteTier::Read,
            AbilitySensitivity::Internal,
            false,
            false,
            "Read restricted risk ledger",
        )
        .query(CreditPingHandler)
        .mcp_tool(McpToolSpec {
            name: "acme.credit.ping".to_owned(),
            description: "Check customer credit ping".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": { "customerCode": { "type": "string" } },
                "required": ["customerCode"]
            }),
            output_schema: None,
            ability: "acme.credit.read".to_owned(),
            read_only: true,
            requires_human_proof: false,
            target_key: "acme.credit.ping_query".to_owned(),
        })
        .ecosystem_search_provider(Arc::new(EcoSearchProvider))
        .inbound_webhook(Arc::new(CountingWebhookHandler {
            calls: Arc::clone(&wh_calls),
        }))
        .data_import_source(Arc::new(JsonImportConnector))
        .build()?;
    state
        .sdk_runtime
        .register_and_boot_aifina_module(Arc::new(eco_mod))?;

    let wh_secret = b"test-hmac-secret-32bytes-minimum".to_vec();
    state
        .sdk_runtime
        .set_webhook_secret("vendor.acme.eco", "bank_notify", wh_secret.clone());

    let app = build_router(Arc::clone(&state));

    // -------------------------------------------------------------------------
    // 1. MCP tool visibility + fail-closed 403
    // -------------------------------------------------------------------------
    let list_body = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {}
    }))?;
    let (status, auth_list) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/mcp/v1")
            .header(header::AUTHORIZATION, format!("Bearer {auth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "tools/list")
            .header("Mcp-Name", "-")
            .body(Body::from(list_body.clone()))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "auth tools/list failed: {auth_list}"
    );
    let auth_has_tool = auth_list["result"]["tools"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|t| t["name"] == "acme.credit.ping"));
    assert!(
        auth_has_tool,
        "authorized actor should see acme.credit.ping: {auth_list}"
    );

    let (status, unauth_list) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/mcp/v1")
            .header(header::AUTHORIZATION, format!("Bearer {unauth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "tools/list")
            .header("Mcp-Name", "-")
            .body(Body::from(list_body))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let unauth_has_tool = unauth_list["result"]["tools"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|t| t["name"] == "acme.credit.ping"));
    assert!(
        !unauth_has_tool,
        "unauthorized actor must NOT see acme.credit.ping"
    );

    let call_body = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "acme.credit.ping",
            "arguments": { "customerCode": "C-42" }
        }
    }))?;
    let (status, call_ok) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/mcp/v1")
            .header(header::AUTHORIZATION, format!("Bearer {auth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "tools/call")
            .header("Mcp-Name", "acme.credit.ping")
            .body(Body::from(call_body.clone()))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "authorized MCP call failed: {call_ok}"
    );
    assert_eq!(call_ok["result"]["customerCode"], "C-42");

    let (status, _call_denied) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/mcp/v1")
            .header(header::AUTHORIZATION, format!("Bearer {unauth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "tools/call")
            .header("Mcp-Name", "acme.credit.ping")
            .body(Body::from(call_body))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "unauthorized MCP call must return 403"
    );

    // -------------------------------------------------------------------------
    // 2. HITL + PII Vault (tenant isolation + crypto-shredding) + WORM Archive
    // -------------------------------------------------------------------------
    let di = state.sdk_runtime.host.services();
    let ctx_a = ctx_for(org_a.clone(), 10);
    let ctx_b = ctx_for(org_b.clone(), 20);

    let hitl = di
        .resolve::<dyn HitlApprovalPort>()
        .ok_or("HitlApprovalPort missing")?;
    let hitl_rec = hitl
        .create_request(
            &ctx_a,
            HitlApprovalRequest {
                target_kind: "doc.payment".to_owned(),
                target_id: "pay_001".to_owned(),
                summary: "Large transfer".to_owned(),
                risk_tier: "high".to_owned(),
                preview_payload: json!({"amountMinor": 500000}),
            },
        )
        .await?;
    assert!(
        hitl.get_status(&ctx_a, &hitl_rec.request_id)
            .await?
            .is_some()
    );
    assert!(
        hitl.get_status(&ctx_b, &hitl_rec.request_id)
            .await?
            .is_none()
    );

    let pii = di
        .resolve::<dyn PiiVaultPort>()
        .ok_or("PiiVaultPort missing")?;
    let token = pii
        .seal_field(&ctx_a, "subj_eco_1", "tax_id", "7707083893")
        .await?;
    assert_eq!(
        pii.unseal_field(&ctx_a, &token.token_id).await?,
        Some("7707083893".to_owned())
    );
    assert_eq!(
        pii.unseal_field(&ctx_b, &token.token_id).await?,
        None,
        "org B must NOT unseal org A PII token"
    );
    let bidx_a = pii.blind_index(&ctx_a, "tax_id", "7707083893").await?;
    let bidx_b = pii.blind_index(&ctx_b, "tax_id", "7707083893").await?;
    assert_eq!(bidx_a, token.blind_index_hex);
    assert_ne!(bidx_a, bidx_b);
    assert_eq!(pii.shred_subject(&ctx_a, "subj_eco_1").await?, 1);
    assert_eq!(
        pii.unseal_field(&ctx_a, &token.token_id).await?,
        None,
        "shredded subject must fail closed"
    );

    let worm = di
        .resolve::<dyn WormArchivePort>()
        .ok_or("WormArchivePort missing")?;
    let retain_until = BusinessDate::new(2031, 12, 31)?;
    let worm_rec = worm
        .seal_package(
            &ctx_a,
            "audit_bundle",
            b"evidence-bytes".to_vec(),
            retain_until,
        )
        .await?;
    assert!(
        worm.verify_package(&ctx_a, &worm_rec.archive_id, &worm_rec.sha256_hex)
            .await?
    );
    assert!(
        !worm
            .verify_package(&ctx_a, &worm_rec.archive_id, "deadbeef")
            .await?
    );
    assert!(
        !worm
            .verify_package(&ctx_b, &worm_rec.archive_id, &worm_rec.sha256_hex)
            .await?
    );

    // -------------------------------------------------------------------------
    // 3. Command palette SearchProviderPort with ability filtering
    // -------------------------------------------------------------------------
    let search_body = serde_json::to_vec(&json!({
        "schemaVersion": "aifina.search/v1",
        "query": "Credit",
        "limit": 20
    }))?;
    let (status, search_before) = send_json(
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
    assert_eq!(
        status,
        StatusCode::OK,
        "palette search failed: {search_before}"
    );
    let items_before = search_before["items"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(items_before.iter().any(|i| i["key"] == "eco_public_1"));
    assert!(!items_before.iter().any(|i| i["key"] == "eco_secret_1"));

    state.sdk_runtime.policy_resolver.grant_module_ability(
        org_a.as_str(),
        auth_sess.actor_id.as_str(),
        "acme.secret.read",
    );
    let (status, search_after) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/ui/command-palette/search")
            .header(header::AUTHORIZATION, format!("Bearer {auth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .body(Body::from(search_body))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let items_after = search_after["items"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(items_after.iter().any(|i| i["key"] == "eco_secret_1"));

    // -------------------------------------------------------------------------
    // 4. Inbound webhook HMAC rejection & inbox deduplication
    // -------------------------------------------------------------------------
    let wh_body = serde_json::to_vec(&json!({ "event": "statement.ready", "seq": 1 }))?;
    let valid_sig = sign_hmac_hex(&wh_secret, &wh_body);

    let (status, _bad) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/webhooks/vendor.acme.eco/bank_notify")
            .header(header::AUTHORIZATION, format!("Bearer {auth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .header("idempotency-key", "wh-http-idem-00001")
            .header("x-aifina-webhook-signature", "0000bad")
            .header("x-aifina-delivery-id", "del-1")
            .body(Body::from(wh_body.clone()))?,
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(wh_calls.load(Ordering::SeqCst), 0);

    let (status, first_ok) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/webhooks/vendor.acme.eco/bank_notify")
            .header(header::AUTHORIZATION, format!("Bearer {auth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .header("idempotency-key", "wh-http-idem-00002")
            .header("x-aifina-webhook-signature", &valid_sig)
            .header("x-aifina-delivery-id", "del-1")
            .body(Body::from(wh_body.clone()))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "webhook first delivery failed: {first_ok}"
    );
    assert_eq!(first_ok["deduplicated"], false);
    assert_eq!(wh_calls.load(Ordering::SeqCst), 1);

    let (status, replay_ok) = send_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v1/sdk/webhooks/vendor.acme.eco/bank_notify")
            .header(header::AUTHORIZATION, format!("Bearer {auth_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_a.as_str())
            .header("idempotency-key", "wh-http-idem-00003")
            .header("x-aifina-webhook-signature", &valid_sig)
            .header("x-aifina-delivery-id", "del-1")
            .body(Body::from(wh_body))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "webhook replay failed: {replay_ok}");
    assert_eq!(replay_ok["deduplicated"], true);
    assert_eq!(wh_calls.load(Ordering::SeqCst), 1);

    // -------------------------------------------------------------------------
    // 5. DataImportSourcePort + OpeningBalanceLoaderPort -> LedgerPostingPort
    // -------------------------------------------------------------------------
    let sources = state.sdk_runtime.host.data_import_sources();
    let src = sources
        .iter()
        .find(|s| s.source_id() == "acme.opening.json")
        .ok_or("import source not registered")?;
    let rub = CurrencyCode::parse("RUB")?;
    let import_json = serde_json::to_vec(&vec![
        OpeningBalanceLine {
            account_code: "51".to_owned(),
            signed_amount: Money::new(250_000, rub)?,
            dimensions: BTreeMap::new(),
        },
        OpeningBalanceLine {
            account_code: "60".to_owned(),
            signed_amount: Money::new(-100_000, rub)?,
            dimensions: BTreeMap::new(),
        },
    ])?;
    let parsed_lines = src.parse_opening_balances(&ctx_a, &import_json).await?;
    let loader = di
        .resolve::<dyn OpeningBalanceLoaderPort>()
        .ok_or("OpeningBalanceLoaderPort missing")?;
    let cutover = BusinessDate::new(2026, 1, 1)?;
    let import_receipt = loader
        .load_opening_balances(&ctx_a, "batch_open_1", cutover, parsed_lines)
        .await?;
    assert_eq!(import_receipt.line_count, 2);

    let ledger = di
        .resolve::<dyn LedgerPostingPort>()
        .ok_or("LedgerPostingPort missing")?;
    let tb = ledger.get_trial_balance(&ctx_a, cutover, cutover).await?;
    let total_dr: i64 = tb.iter().map(|r| r.debit_turnover.minor).sum();
    let total_cr: i64 = tb.iter().map(|r| r.credit_turnover.minor).sum();
    assert_eq!(total_dr, 250_000);
    assert_eq!(
        total_cr, 250_000,
        "opening suspense account 000 must balance the batch"
    );

    Ok(())
}
