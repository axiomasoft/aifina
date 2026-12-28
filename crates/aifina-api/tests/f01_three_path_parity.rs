//! F01 settlement descriptor and scrubbed response contract.
#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/sibling_host.rs"]
mod sibling_host;

use aifina_api::{
    ApiState, build_router,
    mcp::{McpServices, catalog::ToolCatalog, dispatch_scoped_mcp},
};
use aifina_bridges::sibling::{SiblingAdmission, default_external_system, verify};
use aifina_core::{
    ActorKind, CommandReceiptId, OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_sqlite::{adapters::scenario::sibling, standalone_db_opener::SqliteLifecycleHost};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const NAME: &str = "aifina_federation_get_deal_settlement_status";
const SCHEMA: &str = include_str!("../../../contracts/schemas/f01-deal-settlement.v1.schema.json");
const GOLDEN: &str = r#"{"advanceLockApplied":true,"advanceLockRate":"91.80","asOfUtc":"2026-12-14T10:00:00Z","currency":"RUB","dealUuid":"01945000-0000-7000-8000-000000000007","invoicedMinor":"15000000","invoices":[{"docId":"doc_01JFX000000000000000000099","paidMinor":"9000000","status":"partially_paid","totalMinor":"15000000"}],"orgId":"org_01JFX000000000000000000001","outstandingMinor":"6000000","paidMinor":"9000000","schema_version":"aifina.federation.f01_settlement_status.v1","settlementState":"partially_paid"}"#;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const NOW: i64 = 1_797_242_400;
const ORG: &str = "org_01J00000000000000000000001";
const OTHER: &str = "org_01J0000000000000000000000B";
const USER: &str = "usr_01J00000000000000000000001";
const DIR: &str = "dir_00000000000000000000000006";
const DEAL: &str = "01963a80-7c10-7000-8000-0000000000da";

#[test]
fn settlement_descriptor_keeps_metadata_in_pin() -> TestResult {
    let tool = ToolCatalog::canonical()?.get(NAME).ok_or("missing F01")?;
    let mut descriptor = serde_json::to_value(tool.descriptor()?)?;
    let pinned: Vec<Value> = serde_json::from_str(include_str!(
        "../../../contracts/seams/sibling_pinned_mcp_tools.jcs.json"
    ))?;
    assert_eq!(descriptor, pinned[0]);
    assert_eq!(
        descriptor["outputSchema"],
        serde_json::from_str::<Value>(SCHEMA)?
    );
    let meta = descriptor["_meta"]
        .as_object_mut()
        .ok_or("missing metadata")?;
    let pin = meta.remove("com.axioma/schemaPin").ok_or("missing pin")?;
    assert_eq!(pin, format!("sha256:{}", jcs_sha256_hex(&descriptor)?));
    Ok(())
}

#[test]
fn settlement_golden_preserves_minor_units_and_canonical_bytes() -> TestResult {
    let settlement: Value = serde_json::from_str(GOLDEN)?;
    let schema: Value = serde_json::from_str(SCHEMA)?;
    let validator = jsonschema::validator_for(&schema)?;
    assert!(validator.is_valid(&settlement));
    assert_eq!(settlement["outstandingMinor"], "6000000");
    assert_eq!(canonicalize_jcs_string(&settlement)?, GOLDEN);
    assert_eq!(
        jcs_sha256_hex(&settlement)?,
        "08026ba35cf4ac435a82c58bb56b762dd971dd446420d778f23a262f3ccb9d65"
    );
    Ok(())
}

// The HTTP middleware binds LocalSaga itself. Give the in-process transports
// the same SQLite projection and the same clock through their SemanticQuery.
struct SettlementReads(Arc<SqliteLifecycleHost>);

impl SemanticQuery for SettlementReads {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(request.view_key, sibling::SETTLEMENT);
            sibling::LocalSaga(&self.0, NOW * 1000)
                .execute(ctx, request)
                .await
        })
    }
}

async fn create_invoice(app: &Router) -> TestResult {
    let mut form: Value = serde_json::from_str(include_str!(
        "../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let doc = &mut form["document"];
    doc["lines"][0]["price_scaled_11"] = json!("2459016500000000");
    for path in ["/header/totals", "/lines/0/totals"] {
        let totals = doc.pointer_mut(path).ok_or("missing totals")?;
        totals["net"]["minor"] = json!("4918033");
        totals["vat"]["minor"] = json!("1081967");
        totals["gross"]["minor"] = json!("6000000");
    }
    let admission = aifina_api::production::WriteAdmissionRequest {
        leader_mode: aifina_api::production::LeaderMode::Command,
        delegation_ref: None,
        expected_aifina_policy_epoch: 1,
        expected_seat_epoch: 6,
        expected_placement_epoch: 7,
        attempt_key: "1857c4c8f4e30617dd393e9a564e25849fef61d7284134dd7bc6dab9346a66cb".to_owned(),
        body_digest_sha256: "aa03ae6ee21bebf39f60b65e62db757415fb3965fff8af59e0af985cdec7510a"
            .to_owned(),
        operation_id: "op-f01-invoice".to_owned(),
    };
    let grant = aifina_ports::licensing::seat_lease::SeatLeaseGrant {
        lease_id: aifina_core::PrefixedUlid::parse_with_prefix(
            "lse",
            "lse_01J00000000000000000000001",
        )?,
        lease_token: "tok-f01".to_owned(),
        fencing_seq: 1,
        pool_epoch: 6,
        placement_epoch: 7,
        heartbeat_after_sec: 30,
        expires_at_secs: NOW + 300,
    };
    let req = Request::post(format!("/api/v1/seams/sibling/deals/{DEAL}/invoices"))
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", "settlement-invoice")
        .header(
            "X-Sibling-Token",
            launch::sign("test", 7, &launch::claims("invoice", NOW))?,
        )
        .header(
            aifina_api::production::sibling_write_guard::WRITE_ADMISSION_HEADER,
            canonicalize_jcs_string(&admission)?,
        )
        .header(
            aifina_api::production::sibling_write_guard::SEAT_GRANT_HEADER,
            canonicalize_jcs_string(&grant)?,
        )
        .body(Body::from(canonicalize_jcs_string(&form)?))?;
    let (parts, body) = app.clone().oneshot(req).await?.into_parts();
    assert_eq!(parts.status, 201, "{:?}", to_bytes(body, 65536).await?);
    Ok(())
}

async fn post(app: &Router, raw: &str, claims: Value, status: u16) -> TestResult<String> {
    let req = Request::post("/mcp/v1")
        .header("X-Sibling-Token", launch::sign("test", 7, &claims)?)
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tools/call")
        .header("Mcp-Name", NAME)
        .header("Content-Type", "application/json")
        .body(Body::from(raw.to_owned()))?;
    let (parts, body) = app.clone().oneshot(req).await?.into_parts();
    let response = String::from_utf8(to_bytes(body, 65536).await?.to_vec())?;
    assert_eq!(parts.status, status, "{response}");
    Ok(response)
}

#[tokio::test]
async fn settlement_three_path_parity_and_company_isolation() -> TestResult {
    let mut state = ApiState::new(Default::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut state).await?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(
        &include_str!("../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", ORG),
    )?;
    tx.commit()?;
    let other = OrgId::parse(OTHER)?;
    state.authz.with_lock(|s| {
        s.direction_scopes
            .insert((ORG.into(), USER.into()), vec![DIR.into()]);
        s.registry
            .revoke_user_role(&other, USER, "builtin.chief_accountant");
        Ok(())
    })?;
    state.set_clock_override_epoch_secs(Some(NOW));
    state.sibling_verifying_keys.insert(
        "test".into(),
        SigningKey::from_bytes(&[7; 32]).verifying_key(),
    );
    state.semantic_query = Arc::new(SettlementReads(host.clone()));
    state
        .sibling_write_guard()
        .upsert_seat_lease(aifina_api::production::LiveSeatLease {
            lease_id: "lse_01J00000000000000000000001".to_owned(),
            tenant_id: "ten_01J00000000000000000000001".to_owned(),
            org_id: ORG.to_owned(),
            holder_actor_id: aifina_core::ActorId::parse(USER)?,
            fencing_seq: 1,
            pool_epoch: 6,
            placement_epoch: 7,
            expires_at_secs: NOW + 300,
            revoked: false,
        })?;
    let state = Arc::new(state);
    let app = build_router(state.clone());
    let raw = canonicalize_jcs_string(&json!({
        "jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":NAME,"arguments":{"dealUuid":DEAL}}
    }))?;
    let schema = serde_json::from_str(SCHEMA)?;
    let validator = jsonschema::validator_for(&schema)?;
    let empty = post(&app, &raw, launch::claims("empty", NOW), 200).await?;
    let empty: Value = serde_json::from_str(&empty)?;
    let unbilled = &empty["result"]["structuredContent"];
    assert!(validator.is_valid(unbilled), "{empty}");
    assert_eq!(unbilled["settlementState"], "unbilled");
    assert_eq!(unbilled["currency"], "RUB");
    assert_eq!(unbilled["invoicedMinor"], "0");
    assert_eq!(unbilled["paidMinor"], "0");
    assert_eq!(unbilled["outstandingMinor"], "0");
    assert_eq!(unbilled["invoices"], json!([]));
    create_invoice(&app).await?;

    // Native loopback has no sibling launch. Link the same two identities in
    // its default namespace without changing the signed HTTP placement.
    let tx = host.begin_immediate_write().await?;
    let linked = tx.conn()?.execute(
        "INSERT INTO ext_identity_link
         (id,org_id,external_system,entity_kind,external_id,internal_id,created_at,valid_from)
         SELECT CASE entity_kind WHEN 'deal' THEN 'ext_01J00000000000000000000007'
                ELSE 'ext_01J00000000000000000000008' END,
                org_id,?1,entity_kind,external_id,internal_id,created_at,valid_from
         FROM ext_identity_link WHERE org_id=?2 AND external_system='EXT_DEALS'
         AND entity_kind IN ('deal','deal_document')",
        [default_external_system().as_str(), ORG],
    )?;
    assert_eq!(linked, 2);
    tx.commit()?;

    let http = post(&app, &raw, launch::claims("billed", NOW), 200).await?;
    let token = launch::sign("test", 7, &launch::claims("direct", NOW))?;
    let verified = verify(
        &token,
        &state.sibling_verifying_keys,
        &Default::default(),
        NOW,
    )?;
    let (mut ctx, subject) = state
        .admit(verified, NOW * 1000, CommandReceiptId::generate())
        .await?;
    ctx.visible_direction_ids = DIR.into();
    let services = McpServices::from_state(&state);
    let rpc = serde_json::from_str(&raw)?;
    let scoped =
        sibling::admitted(subject, dispatch_scoped_mcp(&state, &ctx, rpc, NOW, true)).await;
    let (parts, body) = scoped.into_parts();
    let bytes = to_bytes(body, 65536).await?;
    assert_eq!(parts.status, 200, "{bytes:?}");
    assert_eq!(bytes.as_ref(), http.as_bytes());
    ctx.actor_kind = ActorKind::Ai;
    let native = services.loopback(&ctx, &raw, NOW).await?;
    assert_eq!(native, http);
    let response: Value = serde_json::from_str(&http)?;
    let result = &response["result"];
    let data = &result["structuredContent"];
    assert!(validator.is_valid(data), "{response}");
    assert_eq!(data["orgId"], ORG);
    assert_eq!(data["dealUuid"], DEAL);
    assert_eq!(data["currency"], "RUB");
    assert_eq!(data["invoicedMinor"], "6000000");
    assert_eq!(data["paidMinor"], "0");
    assert_eq!(data["outstandingMinor"], "6000000");
    assert_eq!(data["settlementState"], "open");
    assert_eq!(data["invoices"][0]["totalMinor"], "6000000");
    assert_eq!(result["isError"], false);
    assert_eq!(
        result["content"],
        json!([{"type":"text","text":canonicalize_jcs_string(data)?}])
    );

    let mut foreign = launch::claims("other", NOW);
    foreign["company_id"] = json!("01963a80-7c10-7000-8000-000000000001");
    let denied = post(&app, &raw, foreign, 403).await?;
    ctx.org_id = other;
    let loopback = services.loopback(&ctx, &raw, NOW).await?;
    ctx.actor_kind = ActorKind::Human;
    let scoped = dispatch_scoped_mcp(&state, &ctx, serde_json::from_str(&raw)?, NOW, true).await;
    assert_eq!(scoped.status(), 403);
    let body = to_bytes(scoped.into_body(), 65536).await?;
    for bytes in [denied.as_bytes(), loopback.as_bytes(), body.as_ref()] {
        let problem: Value = serde_json::from_slice(bytes)?;
        assert_eq!(problem["status"], 403, "{problem}");
        assert!(problem.get("result").is_none());
    }
    Ok(())
}
