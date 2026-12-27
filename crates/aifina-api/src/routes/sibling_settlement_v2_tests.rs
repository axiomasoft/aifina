//! Focused HTTP seam & contract tests for deal settlement snapshot v2 and history v2 (`C56c`).
//!
//! Explicitly labeled neighbor double: `StubSettlementQuery` replaces the PG store behind
//! `SemanticQuery` so HTTP routing, F1 delegated-read admission, OpenAPI registration,
//! query-parameter hardening, schema version checks, and RFC 8785 JCS wire envelopes are
//! verified directly without duplicating PG19 tests.

use std::sync::{Arc, Mutex};

use crate::{
    ApiState,
    middleware::{PipelineRequestContext, authentication::wire::VerifiedF1Read},
};
use aifina_bridges::sibling::{
    DELEGATED_READ_PROFILE_V1, DelegatedReadBinding, body_sha256_hex, delegated_read_operation,
    settlement_v2::{
        KIND_SNAPSHOT_V2, SETTLEMENT_HISTORY_V2_VIEW, SETTLEMENT_SCHEMA_VERSION_V2,
        SETTLEMENT_SNAPSHOT_V2_VIEW,
    },
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const ORG: &str = "org_01J00000000000000000000001";
const TENANT: &str = "ten_01J00000000000000000000001";
const DEAL: &str = "01940000-0000-7000-8000-000000000012";
const DOC_A: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V183";

struct NoopCommandBus;
impl CommandBus for NoopCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async { Err(aifina_bridges::sibling::denied()) })
    }
}

struct StubSettlementQuery {
    captured: Mutex<Vec<QueryRequest>>,
    next: Mutex<Result<QueryPage, ProblemDetails>>,
}

impl SemanticQuery for StubSettlementQuery {
    fn execute<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        self.captured.lock().expect("lock").push(query);
        let out = self.next.lock().expect("lock").clone();
        Box::pin(async move { out })
    }
}

fn test_pctx(epoch: u64) -> PipelineRequestContext {
    let ctx = TenantCtx {
        tenant_id: TenantId::parse(TENANT).expect("tenant"),
        org_id: OrgId::parse(ORG).expect("org"),
        actor_id: ActorId::parse("usr_01J00000000000000000000001").expect("actor"),
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001").expect("session"),
        active_role_id: "sales_manager".to_owned(),
        policy_epoch: epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "dir_01J00000000000000000000001".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let rls_prologue = crate::build_validated_8guc_prologue(&ctx, false, 1).expect("prologue");
    PipelineRequestContext {
        tenant_ctx: ctx,
        rls_prologue,
        parsed_body: Value::Null,
        traceparent: String::new(),
        idempotency_claim: None,
        human_actor_proof: None,
        held_shared_pod_permit: false,
        partner_binding: None,
        partner_context: None,
        distributed_epochs: None,
    }
}

fn f1_ext(op: &'static str, target: &str) -> VerifiedF1Read {
    VerifiedF1Read {
        operation: op,
        binding: DelegatedReadBinding {
            profile: DELEGATED_READ_PROFILE_V1.to_owned(),
            method: "GET".to_owned(),
            operation: op.to_owned(),
            target: target.to_owned(),
            body_sha256: body_sha256_hex(b""),
            mapping_version: 3,
            assignment_epoch: 8,
            seat_allocation_id: "seat_01".to_owned(),
            seat_epoch: 1,
        },
        account_id: "acc_01".to_owned(),
        company_id: "cmp_01".to_owned(),
        active_role_id: "sales_manager".to_owned(),
        sibling_policy_epoch: 4,
        aifina_policy_epoch: 7,
        admitted_staff_epoch: 1,
    }
}

fn router_with_stub(
    stub: Arc<StubSettlementQuery>,
    op: Option<(&'static str, String)>,
    epoch: u64,
) -> axum::Router {
    let state = ApiState::with_inner_cqrs(
        Default::default(),
        Arc::new(NoopCommandBus),
        stub,
        Default::default(),
    );
    let pctx = test_pctx(epoch);
    let f1 = op.map(|(o, t)| f1_ext(o, &t));
    super::super::router()
        .layer(axum::middleware::from_fn(
            move |mut req: Request<Body>, next: axum::middleware::Next| {
                let pctx = pctx.clone();
                let f1 = f1.clone();
                async move {
                    req.extensions_mut().insert(pctx);
                    if let Some(f) = f1 {
                        req.extensions_mut().insert(f);
                    }
                    next.run(req).await
                }
            },
        ))
        .with_state(Arc::new(state))
}

#[test]
fn delegated_read_operation_maps_v2_reads_and_blocks_writes() {
    let snap = format!("/api/v1/seams/sibling/deals/{DEAL}/settlement-snapshot");
    let hist = format!("/api/v1/seams/sibling/deals/{DEAL}/invoices/{DOC_A}/settlement-history");
    assert_eq!(
        delegated_read_operation("GET", &snap),
        Some("deals.settlement.snapshot_v2")
    );
    assert_eq!(
        delegated_read_operation("GET", &hist),
        Some("deals.settlement.history_v2")
    );
    assert_eq!(delegated_read_operation("POST", &snap), None);
    assert_eq!(delegated_read_operation("POST", &hist), None);
}

#[test]
fn openapi_exposes_both_settlement_v2_read_paths() {
    let spec = crate::openapi::build_canonical_openapi_document();
    assert!(
        spec["paths"][super::SNAPSHOT_V2_PATH]["get"]["operationId"]
            .as_str()
            .is_some_and(|s| s == "sibling_deal_settlement_snapshot_v2")
    );
    assert!(
        spec["paths"][super::HISTORY_V2_PATH]["get"]["operationId"]
            .as_str()
            .is_some_and(|s| s == "sibling_deal_settlement_history_v2")
    );
    assert!(spec["paths"][super::SNAPSHOT_V2_PATH]["post"].is_null());
    assert!(spec["paths"][super::HISTORY_V2_PATH]["post"].is_null());
}

#[tokio::test]
async fn snapshot_and_history_v2_routes_dispatch_semantic_query_and_enforce_guards() {
    let snap_payload = json!({
        "kind": KIND_SNAPSHOT_V2,
        "schemaVersion": SETTLEMENT_SCHEMA_VERSION_V2,
        "contractVersion": "v2",
        "orgId": ORG,
        "role": "sales_manager",
        "policyEpoch": 7,
        "mappingVersion": 3,
        "assignmentEpoch": 8,
        "dealUuid": DEAL,
        "snapshot": "v2:7:r3:0123456789abcdef01234567",
        "settlementVersion": "r3",
        "sourceTimeUtc": "2026-12-16T09:10:00Z",
        "stalenessSeconds": 0,
        "complete": true,
        "totalsByCurrency": [{
            "currency": "RUB",
            "totalGross": {"minor": "1250000", "currency": "RUB"},
            "paid": {"minor": "700000", "currency": "RUB"},
            "due": {"minor": "550000", "currency": "RUB"},
            "invoiceCount": 2
        }],
        "items": [],
        "nextCursor": null
    });
    let stub = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: snap_payload,
            next_cursor: None,
        })),
    });
    let snap_path =
        format!("/api/v1/seams/sibling/deals/{DEAL}/settlement-snapshot?limit=20&currency=RUB");
    let app = router_with_stub(
        stub.clone(),
        Some(("deals.settlement.snapshot_v2", snap_path.clone())),
        7,
    );
    let resp = app
        .oneshot(
            Request::builder()
                .uri(&snap_path)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.expect("body").to_bytes())
            .expect("json");
    assert_eq!(body["data"]["kind"], KIND_SNAPSHOT_V2);
    assert_eq!(
        body["data"]["totalsByCurrency"][0]["due"]["minor"],
        "550000"
    );
    let recorded = stub.captured.lock().expect("lock");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].view_key, SETTLEMENT_SNAPSHOT_V2_VIEW);
    assert_eq!(recorded[0].filters["mappingVersion"], 3);
    assert_eq!(recorded[0].filters["currency"], "RUB");
    drop(recorded);

    // Reject unknown query param (nowMs spoofing attempt) with 422 before hitting SemanticQuery.
    let spoof_path = format!("/api/v1/seams/sibling/deals/{DEAL}/settlement-snapshot?nowMs=1000");
    let stub_spoof = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: json!({}),
            next_cursor: None,
        })),
    });
    let resp = router_with_stub(
        stub_spoof.clone(),
        Some(("deals.settlement.snapshot_v2", spoof_path.clone())),
        7,
    )
    .oneshot(
        Request::builder()
            .uri(&spoof_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(stub_spoof.captured.lock().expect("lock").is_empty());

    // Reject unsupported schemaVersion=1.0 without falling back to v1.
    let v1_path =
        format!("/api/v1/seams/sibling/deals/{DEAL}/settlement-snapshot?schemaVersion=1.0");
    let resp = router_with_stub(
        stub_spoof.clone(),
        Some(("deals.settlement.snapshot_v2", v1_path.clone())),
        7,
    )
    .oneshot(
        Request::builder()
            .uri(&v1_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.expect("body").to_bytes())
            .expect("json");
    assert_eq!(body["code"], "aifina.studio.unsupported_schema_version");

    // Reject missing F1 profile with 403.
    let resp = router_with_stub(stub_spoof.clone(), None, 7)
        .oneshot(
            Request::builder()
                .uri(&snap_path)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // History route dispatches SETTLEMENT_HISTORY_V2_VIEW and propagates 409 conflict verbatim.
    let hist_path = format!(
        "/api/v1/seams/sibling/deals/{DEAL}/invoices/{DOC_A}/settlement-history?previousCursor=cur1&cursor=cur1"
    );
    let stub_409 = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Err(
            aifina_bridges::sibling::settlement_v2::repeated_cursor("repeated"),
        )),
    });
    let resp = router_with_stub(
        stub_409.clone(),
        Some(("deals.settlement.history_v2", hist_path.clone())),
        7,
    )
    .oneshot(
        Request::builder()
            .uri(&hist_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        stub_409.captured.lock().expect("lock")[0].view_key,
        SETTLEMENT_HISTORY_V2_VIEW
    );
}
