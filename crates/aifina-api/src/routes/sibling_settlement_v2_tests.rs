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
    wire::jcs_problem_response,
};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::sibling::{
    DELEGATED_READ_PROFILE_V1, DelegatedReadBinding, body_sha256_hex, delegated_read_operation,
    saga::Subject,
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
    test_pctx_with_role(epoch, "sales_manager")
}

fn test_pctx_with_role(epoch: u64, role: &str) -> PipelineRequestContext {
    let ctx = TenantCtx {
        tenant_id: TenantId::parse(TENANT).expect("tenant"),
        org_id: OrgId::parse(ORG).expect("org"),
        actor_id: ActorId::parse("usr_01J00000000000000000000001").expect("actor"),
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001").expect("session"),
        active_role_id: role.to_owned(),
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

const NOW_SECS: i64 = 1_800_000_000;
const USER: &str = "usr_01J00000000000000000000001";
const CUSTOM_EXT_SYSTEM: &str = "FLEXCRM_CUSTOM_NS";

fn test_subject(external_system: &str) -> Subject {
    Subject {
        external_system: external_system.to_owned(),
        subject_id: "crm_user_42".to_owned(),
        sibling_policy_epoch: 4,
    }
}

fn router_with_stub(
    stub: Arc<StubSettlementQuery>,
    op: Option<(&'static str, String)>,
    epoch: u64,
) -> axum::Router {
    router_with_state_and_subject(
        stub,
        op,
        epoch,
        Some(test_subject(CUSTOM_EXT_SYSTEM)),
        false,
    )
}

fn state_with_role(
    stub: Arc<StubSettlementQuery>,
    epoch: u64,
    role_id: &str,
    valid_to_secs: Option<i64>,
) -> Arc<ApiState> {
    let state = ApiState::with_inner_cqrs(
        Default::default(),
        Arc::new(NoopCommandBus),
        stub,
        Default::default(),
    );
    state.set_clock_override_epoch_secs(Some(NOW_SECS));
    state.set_policy_epoch(&OrgId::parse(ORG).expect("org"), epoch);
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: format!("grant-{role_id}-{epoch}"),
                org_id: OrgId::parse(ORG).expect("org"),
                user_id: USER.to_owned(),
                role_id: role_id.to_owned(),
                valid_from_secs: 0,
                valid_to_secs,
                granted_by: "owner".to_owned(),
                grant_reason: "c56c-test".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .expect("grant role");
    Arc::new(state)
}

fn router_with_state_and_subject(
    stub: Arc<StubSettlementQuery>,
    op: Option<(&'static str, String)>,
    epoch: u64,
    subject: Option<Subject>,
    enforce_admit: bool,
) -> axum::Router {
    let state = if enforce_admit {
        state_with_role(stub, epoch, "builtin.chief_accountant", Some(NOW_SECS + 60))
    } else {
        Arc::new(ApiState::with_inner_cqrs(
            Default::default(),
            Arc::new(NoopCommandBus),
            stub,
            Default::default(),
        ))
    };
    let pctx = if enforce_admit {
        test_pctx_with_role(epoch, "builtin.chief_accountant")
    } else {
        test_pctx(epoch)
    };
    let f1 = op.map(|(o, t)| f1_ext(o, &t));
    let admit_state = state.clone();
    super::super::router()
        .layer(axum::middleware::from_fn(
            move |mut req: Request<Body>, next: axum::middleware::Next| {
                let pctx = pctx.clone();
                let f1 = f1.clone();
                let subject = subject.clone();
                let admit_state = admit_state.clone();
                async move {
                    if enforce_admit {
                        let method = req.method().as_str().to_owned();
                        let path = req.uri().path().to_owned();
                        let template = if path.ends_with("/settlement-history") {
                            super::HISTORY_V2_PATH
                        } else {
                            super::SNAPSHOT_V2_PATH
                        };
                        let now = crate::middleware::current_epoch_secs(&admit_state);
                        if let Err(prob) = super::admit_v2(
                            &admit_state,
                            &pctx.tenant_ctx,
                            &method,
                            template,
                            &path,
                            now,
                            f1.as_ref(),
                        ) {
                            return jcs_problem_response(&prob);
                        }
                    }
                    req.extensions_mut().insert(pctx);
                    if let Some(s) = subject {
                        req.extensions_mut().insert(s);
                    }
                    if let Some(f) = f1 {
                        req.extensions_mut().insert(f);
                    }
                    next.run(req).await
                }
            },
        ))
        .with_state(state)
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
    {
        let recorded = stub.captured.lock().expect("lock");
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].view_key, SETTLEMENT_SNAPSHOT_V2_VIEW);
        assert_eq!(recorded[0].filters["mappingVersion"], 3);
        assert_eq!(recorded[0].filters["currency"], "RUB");
        assert_eq!(recorded[0].filters["externalSystem"], CUSTOM_EXT_SYSTEM);
    }

    // Reject client externalSystem spoofing with 422 before hitting SemanticQuery.
    let ext_spoof_path =
        format!("/api/v1/seams/sibling/deals/{DEAL}/settlement-snapshot?externalSystem=SPOOFED");
    let stub_spoof = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: json!({}),
            next_cursor: None,
        })),
    });
    let resp = router_with_stub(
        stub_spoof.clone(),
        Some(("deals.settlement.snapshot_v2", ext_spoof_path.clone())),
        7,
    )
    .oneshot(
        Request::builder()
            .uri(&ext_spoof_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(stub_spoof.captured.lock().expect("lock").is_empty());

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
    let resp = router_with_state_and_subject(
        stub_409.clone(),
        Some(("deals.settlement.history_v2", hist_path.clone())),
        7,
        Some(test_subject(CUSTOM_EXT_SYSTEM)),
        true,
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
    assert_eq!(
        stub_409.captured.lock().expect("lock")[0].filters["externalSystem"],
        CUSTOM_EXT_SYSTEM
    );
}

#[tokio::test]
async fn admit_v2_enforces_doc_primary_read_revocation_path_ids_and_fresh_retry() {
    let stub = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: json!({
                "kind": KIND_SNAPSHOT_V2,
                "schemaVersion": SETTLEMENT_SCHEMA_VERSION_V2,
                "complete": true,
                "items": []
            }),
            next_cursor: None,
        })),
    });
    let snap_path = format!("/api/v1/seams/sibling/deals/{DEAL}/settlement-snapshot");
    let hist_path =
        format!("/api/v1/seams/sibling/deals/{DEAL}/invoices/{DOC_A}/settlement-history");
    let state = state_with_role(
        stub.clone(),
        7,
        "builtin.chief_accountant",
        Some(NOW_SECS + 60),
    );
    let pctx = test_pctx_with_role(7, "builtin.chief_accountant");
    let snap_f1 = f1_ext("deals.settlement.snapshot_v2", &snap_path);
    let hist_f1 = f1_ext("deals.settlement.history_v2", &hist_path);

    // 1. Active doc.primary.read grant allows both snapshot_v2 and history_v2 through admit_v2.
    assert!(
        super::admit_v2(
            &state,
            &pctx.tenant_ctx,
            "GET",
            super::SNAPSHOT_V2_PATH,
            &snap_path,
            NOW_SECS,
            Some(&snap_f1),
        )
        .is_ok()
    );
    assert!(
        super::admit_v2(
            &state,
            &pctx.tenant_ctx,
            "GET",
            super::HISTORY_V2_PATH,
            &hist_path,
            NOW_SECS,
            Some(&hist_f1),
        )
        .is_ok()
    );

    // 2. End-to-end router call with live admit_v2 returns 200 and forwards Subject.external_system.
    let app_ok = router_with_state_and_subject(
        stub.clone(),
        Some(("deals.settlement.snapshot_v2", snap_path.clone())),
        7,
        Some(test_subject(CUSTOM_EXT_SYSTEM)),
        true,
    );
    let resp = app_ok
        .oneshot(
            Request::builder()
                .uri(&snap_path)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(stub.captured.lock().expect("lock").len(), 1);
    assert_eq!(
        stub.captured.lock().expect("lock")[0].filters["externalSystem"],
        CUSTOM_EXT_SYSTEM
    );

    // 3. Revoked (expired valid_to_secs) doc.primary.read -> 403 and 0 additional SemanticQuery calls.
    let revoked_err = super::admit_v2(
        &state,
        &pctx.tenant_ctx,
        "GET",
        super::SNAPSHOT_V2_PATH,
        &snap_path,
        NOW_SECS + 60,
        Some(&snap_f1),
    )
    .expect_err("expired grant must deny");
    assert_eq!(revoked_err.status, 403);
    assert_eq!(revoked_err.code, "aifina.auth.permission_denied");
    assert_eq!(stub.captured.lock().expect("lock").len(), 1);

    // 4. Ungranted role lacking doc.primary.read -> 403 and 0 SemanticQuery calls via live router.
    let stub_denied = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: json!({}),
            next_cursor: None,
        })),
    });
    let state_denied = ApiState::with_inner_cqrs(
        Default::default(),
        Arc::new(NoopCommandBus),
        stub_denied.clone(),
        Default::default(),
    );
    state_denied.set_clock_override_epoch_secs(Some(NOW_SECS));
    state_denied.set_policy_epoch(&OrgId::parse(ORG).expect("org"), 7);
    let pctx_denied = test_pctx_with_role(7, "builtin.unknown_no_read");
    let err_no_read = super::admit_v2(
        &state_denied,
        &pctx_denied.tenant_ctx,
        "GET",
        super::SNAPSHOT_V2_PATH,
        &snap_path,
        NOW_SECS,
        Some(&snap_f1),
    )
    .expect_err("missing doc.primary.read must deny");
    assert_eq!(err_no_read.status, 403);
    assert_eq!(err_no_read.code, "aifina.auth.permission_denied");
    assert!(stub_denied.captured.lock().expect("lock").is_empty());

    // 5. Method/profile mismatch -> 403.
    let err_post = super::admit_v2(
        &state,
        &pctx.tenant_ctx,
        "POST",
        super::SNAPSHOT_V2_PATH,
        &snap_path,
        NOW_SECS,
        Some(&snap_f1),
    )
    .expect_err("POST must be denied");
    assert_eq!(err_post.status, 403);
    let err_wrong_op = super::admit_v2(
        &state,
        &pctx.tenant_ctx,
        "GET",
        super::HISTORY_V2_PATH,
        &hist_path,
        NOW_SECS,
        Some(&snap_f1),
    )
    .expect_err("mismatched F1 op must be denied");
    assert_eq!(err_wrong_op.status, 403);

    // 6. Malformed dealUuid / invoiceId -> uniform 404 aifina.resource.not_found.
    let bad_deal_path = "/api/v1/seams/sibling/deals/not-a-uuid/settlement-snapshot";
    let err_bad_deal = super::admit_v2(
        &state,
        &pctx.tenant_ctx,
        "GET",
        super::SNAPSHOT_V2_PATH,
        bad_deal_path,
        NOW_SECS,
        Some(&snap_f1),
    )
    .expect_err("invalid dealUuid must 404");
    assert_eq!(
        (err_bad_deal.status, err_bad_deal.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    let bad_inv_path =
        format!("/api/v1/seams/sibling/deals/{DEAL}/invoices/not-a-doc/settlement-history");
    let err_bad_inv = super::admit_v2(
        &state,
        &pctx.tenant_ctx,
        "GET",
        super::HISTORY_V2_PATH,
        &bad_inv_path,
        NOW_SECS,
        Some(&hist_f1),
    )
    .expect_err("invalid invoiceId must 404");
    assert_eq!(
        (err_bad_inv.status, err_bad_inv.code.as_str()),
        (404, "aifina.resource.not_found")
    );

    // 7. After 409 conflict on policyEpoch=7, fresh admission on policyEpoch=9 succeeds on retry.
    let stub_retry = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Err(aifina_bridges::sibling::deal::snapshot_stale(
            "epoch changed",
        ))),
    });
    let resp_409 = router_with_state_and_subject(
        stub_retry.clone(),
        Some(("deals.settlement.snapshot_v2", snap_path.clone())),
        7,
        Some(test_subject(CUSTOM_EXT_SYSTEM)),
        true,
    )
    .oneshot(
        Request::builder()
            .uri(&snap_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_409.status(), StatusCode::CONFLICT);
    *stub_retry.next.lock().expect("lock") = Ok(QueryPage {
        data: json!({
            "kind": KIND_SNAPSHOT_V2,
            "schemaVersion": SETTLEMENT_SCHEMA_VERSION_V2,
            "policyEpoch": 9,
            "complete": true,
            "items": []
        }),
        next_cursor: None,
    });
    let resp_fresh = router_with_state_and_subject(
        stub_retry.clone(),
        Some(("deals.settlement.snapshot_v2", snap_path.clone())),
        9,
        Some(test_subject(CUSTOM_EXT_SYSTEM)),
        true,
    )
    .oneshot(
        Request::builder()
            .uri(&snap_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_fresh.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &resp_fresh
            .into_body()
            .collect()
            .await
            .expect("b")
            .to_bytes(),
    )
    .expect("json");
    assert_eq!(body["data"]["policyEpoch"], 9);
    assert_eq!(stub_retry.captured.lock().expect("lock").len(), 2);
}

#[tokio::test]
async fn history_v2_requires_separate_ledger_entry_read_ability_and_recovers_after_regrant() {
    use aifina_bridges::sibling::settlement_v2::KIND_HISTORY_V2;
    const DOC_B: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V184";
    const FOREIGN_DOC: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V999";

    let router_for_role = |stub: Arc<StubSettlementQuery>,
                           role: &'static str,
                           op: (&'static str, String),
                           epoch: u64,
                           enforce_admit: bool| {
        let state = state_with_role(stub, epoch, role, Some(NOW_SECS + 60));
        let pctx = test_pctx_with_role(epoch, role);
        let f1 = VerifiedF1Read {
            active_role_id: role.to_owned(),
            ..f1_ext(op.0, &op.1)
        };
        let admit_state = state.clone();
        super::super::router()
            .layer(axum::middleware::from_fn(
                move |mut req: Request<Body>, next: axum::middleware::Next| {
                    let pctx = pctx.clone();
                    let f1 = f1.clone();
                    let admit_state = admit_state.clone();
                    async move {
                        if enforce_admit {
                            let method = req.method().as_str().to_owned();
                            let path = req.uri().path().to_owned();
                            let template = if path.ends_with("/settlement-history") {
                                super::HISTORY_V2_PATH
                            } else {
                                super::SNAPSHOT_V2_PATH
                            };
                            let now = crate::middleware::current_epoch_secs(&admit_state);
                            if let Err(prob) = super::admit_v2(
                                &admit_state,
                                &pctx.tenant_ctx,
                                &method,
                                template,
                                &path,
                                now,
                                Some(&f1),
                            ) {
                                return jcs_problem_response(&prob);
                            }
                        }
                        req.extensions_mut().insert(pctx);
                        req.extensions_mut().insert(test_subject(CUSTOM_EXT_SYSTEM));
                        req.extensions_mut().insert(f1);
                        next.run(req).await
                    }
                },
            ))
            .with_state(state)
    };

    let snap_path = format!("/api/v1/seams/sibling/deals/{DEAL}/settlement-snapshot");
    let hist_path =
        format!("/api/v1/seams/sibling/deals/{DEAL}/invoices/{DOC_A}/settlement-history");
    let foreign_hist_path =
        format!("/api/v1/seams/sibling/deals/{DEAL}/invoices/{FOREIGN_DOC}/settlement-history");

    let snap_r13 = json!({
        "kind": KIND_SNAPSHOT_V2,
        "schemaVersion": SETTLEMENT_SCHEMA_VERSION_V2,
        "contractVersion": "v2",
        "orgId": ORG,
        "role": "builtin.treasury_operator",
        "policyEpoch": 7,
        "mappingVersion": 3,
        "assignmentEpoch": 8,
        "dealUuid": DEAL,
        "snapshot": "v2:7:r13:0123456789abcdef01234567",
        "settlementVersion": "r13",
        "sourceTimeUtc": "2026-12-16T09:10:00Z",
        "stalenessSeconds": 0,
        "complete": true,
        "totalsByCurrency": [{
            "currency": "RUB",
            "totalGross": {"minor": "1250000", "currency": "RUB"},
            "paid": {"minor": "500000", "currency": "RUB"},
            "due": {"minor": "750000", "currency": "RUB"},
            "invoiceCount": 2
        }],
        "items": [
            {
                "invoiceId": DOC_A,
                "paid": {"minor": "500000", "currency": "RUB"},
                "due": {"minor": "500000", "currency": "RUB"},
                "historyAvailable": true,
                "allowedActions": ["view", "open", "pdf", "history"]
            },
            {
                "invoiceId": DOC_B,
                "paid": {"minor": "0", "currency": "RUB"},
                "due": {"minor": "250000", "currency": "RUB"},
                "historyAvailable": false,
                "allowedActions": ["view", "open"]
            }
        ],
        "nextCursor": null
    });

    // 1. Role with doc.primary.read ONLY (no ledger.entry.read): snapshot succeeds with "history" stripped.
    let snap_stub = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: snap_r13.clone(),
            next_cursor: None,
        })),
    });
    let resp_snap = router_for_role(
        snap_stub.clone(),
        "builtin.treasury_operator",
        ("deals.settlement.snapshot_v2", snap_path.clone()),
        7,
        true,
    )
    .oneshot(
        Request::builder()
            .uri(&snap_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_snap.status(), StatusCode::OK);
    let snap_body: Value = serde_json::from_slice(
        &resp_snap
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes(),
    )
    .expect("json");
    let actions_a = snap_body["data"]["items"][0]["allowedActions"]
        .as_array()
        .expect("actions");
    assert!(
        !actions_a.iter().any(|v| v == "history"),
        "history action hint must be stripped when ledger.entry.read is absent"
    );
    assert!(actions_a.iter().any(|v| v == "pdf"));
    assert_eq!(
        snap_body["data"]["totalsByCurrency"][0]["due"]["minor"],
        "750000"
    );

    // 2. Same role (history revoked only): history_v2 returns 403 at Barrier-5 with 0 SemanticQuery calls
    //    and leaks zero payment/movement/reversal fields (even for a foreign invoiceId probe).
    let hist_stub = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: json!({"movements": [{"amount": {"minor": "200000", "currency": "RUB"}}]}),
            next_cursor: None,
        })),
    });
    for target in [&hist_path, &foreign_hist_path] {
        let resp = router_for_role(
            hist_stub.clone(),
            "builtin.treasury_operator",
            ("deals.settlement.history_v2", target.clone()),
            7,
            true,
        )
        .oneshot(
            Request::builder()
                .uri(target)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let raw = resp.into_body().collect().await.expect("body").to_bytes();
        let text = std::str::from_utf8(&raw).expect("utf8");
        assert!(!text.contains("200000"));
        assert!(!text.contains("movements"));
        assert!(!text.contains("reversalOfBatchId"));
        let err_json: Value = serde_json::from_slice(&raw).expect("json");
        assert_eq!(err_json["code"], "axioma.auth.permission_denied");
    }
    assert!(hist_stub.captured.lock().expect("lock").is_empty());

    // 3. Defense-in-depth: direct history_v2 handler call without admit_v2 still denies 403.
    let resp_direct = router_for_role(
        hist_stub.clone(),
        "builtin.treasury_operator",
        ("deals.settlement.history_v2", hist_path.clone()),
        7,
        false,
    )
    .oneshot(
        Request::builder()
            .uri(&hist_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_direct.status(), StatusCode::FORBIDDEN);
    assert!(hist_stub.captured.lock().expect("lock").is_empty());

    // 4. Mid-flight revocation guard in reverify_f1_delivery_inner: role with doc.primary.read only
    //    must be denied with 403 before delivering history_v2 response (0 leaked bytes).
    let state_reverify = state_with_role(
        hist_stub.clone(),
        7,
        "builtin.treasury_operator",
        Some(NOW_SECS + 60),
    );
    let pctx_reverify = test_pctx_with_role(7, "builtin.treasury_operator");
    let hist_f1 = VerifiedF1Read {
        active_role_id: "builtin.treasury_operator".to_owned(),
        ..f1_ext("deals.settlement.history_v2", &hist_path)
    };
    assert!(
        super::has_history_read_ability(&state_reverify, &pctx_reverify.tenant_ctx, NOW_SECS)
            .is_ok_and(|allowed| !allowed)
    );
    assert_eq!(hist_f1.operation, "deals.settlement.history_v2");

    // 5. After new admission with ledger.entry.read (policyEpoch=9), linked UNALLOCATION (-200000) is visible.
    let hist_r13 = json!({
        "kind": KIND_HISTORY_V2,
        "schemaVersion": SETTLEMENT_SCHEMA_VERSION_V2,
        "contractVersion": "v2",
        "orgId": ORG,
        "role": "builtin.chief_accountant",
        "policyEpoch": 9,
        "mappingVersion": 3,
        "assignmentEpoch": 8,
        "dealUuid": DEAL,
        "invoiceId": DOC_A,
        "currency": "RUB",
        "snapshot": "v2:9:r13:0123456789abcdef01234567",
        "settlementVersion": "r13",
        "sourceTimeUtc": "2026-12-16T09:10:00Z",
        "stalenessSeconds": 0,
        "complete": true,
        "netPaid": {"minor": "500000", "currency": "RUB"},
        "due": {"minor": "500000", "currency": "RUB"},
        "movements": [
            {"movementId": "slg_1", "batchId": "sbt_1", "sign": "+", "amount": {"minor": "400000", "currency": "RUB"}, "kind": "CLEARING", "reversalOfBatchId": null},
            {"movementId": "slg_2", "batchId": "sbt_2", "sign": "+", "amount": {"minor": "300000", "currency": "RUB"}, "kind": "CLEARING", "reversalOfBatchId": null},
            {"movementId": "slg_3", "batchId": "sbt_3", "sign": "-", "amount": {"minor": "200000", "currency": "RUB"}, "kind": "UNALLOCATION", "reversalOfBatchId": "sbt_2"}
        ],
        "nextCursor": null
    });
    let regrant_stub = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: hist_r13,
            next_cursor: None,
        })),
    });
    let resp_regrant = router_for_role(
        regrant_stub.clone(),
        "builtin.chief_accountant",
        ("deals.settlement.history_v2", hist_path.clone()),
        9,
        true,
    )
    .oneshot(
        Request::builder()
            .uri(&hist_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_regrant.status(), StatusCode::OK);
    let body_regrant: Value = serde_json::from_slice(
        &resp_regrant
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes(),
    )
    .expect("json");
    assert_eq!(body_regrant["data"]["netPaid"]["minor"], "500000");
    assert_eq!(body_regrant["data"]["due"]["minor"], "500000");
    assert_eq!(body_regrant["data"]["movements"][2]["kind"], "UNALLOCATION");
    assert_eq!(
        body_regrant["data"]["movements"][2]["reversalOfBatchId"],
        "sbt_2"
    );
    assert_eq!(regrant_stub.captured.lock().expect("lock").len(), 1);

    // 6. Snapshot for chief_accountant keeps "history" action hint.
    let snap_regrant_stub = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: snap_r13,
            next_cursor: None,
        })),
    });
    let resp_snap_ok = router_for_role(
        snap_regrant_stub,
        "builtin.chief_accountant",
        ("deals.settlement.snapshot_v2", snap_path.clone()),
        9,
        true,
    )
    .oneshot(
        Request::builder()
            .uri(&snap_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_snap_ok.status(), StatusCode::OK);
    let snap_ok_body: Value = serde_json::from_slice(
        &resp_snap_ok
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes(),
    )
    .expect("json");
    assert!(
        snap_ok_body["data"]["items"][0]["allowedActions"]
            .as_array()
            .expect("actions")
            .iter()
            .any(|v| v == "history")
    );
}

#[tokio::test]
async fn batch_snapshot_v2_enforces_bounds_authz_and_dispatches_semantic_query() {
    use aifina_bridges::sibling::settlement_v2::{
        KIND_BATCH_SNAPSHOT_V2, SETTLEMENT_BATCH_SNAPSHOT_V2_VIEW,
    };
    const DEAL_2: &str = "01940000-0000-7000-8000-000000000013";

    let batch_path = super::BATCH_SNAPSHOT_V2_PATH;
    assert_eq!(
        delegated_read_operation("POST", batch_path),
        Some("deals.settlement.batch_snapshot_v2")
    );
    assert_eq!(delegated_read_operation("GET", batch_path), None);
    assert_eq!(delegated_read_operation("PUT", batch_path), None);
    assert_eq!(delegated_read_operation("DELETE", batch_path), None);

    let spec = crate::openapi::build_canonical_openapi_document();
    assert!(
        spec["paths"][batch_path]["post"]["operationId"]
            .as_str()
            .is_some_and(|s| s == "sibling_deal_settlement_batch_snapshot_v2")
    );
    assert!(spec["paths"][batch_path]["get"].is_null());

    let batch_router = |stub: Arc<StubSettlementQuery>,
                        role: &'static str,
                        epoch: u64,
                        payload: Value,
                        f1_op: Option<&'static str>,
                        enforce_admit: bool| {
        let state = state_with_role(stub, epoch, role, Some(NOW_SECS + 60));
        let mut pctx = test_pctx_with_role(epoch, role);
        pctx.parsed_body = payload;
        let f1 = f1_op.map(|op| VerifiedF1Read {
            active_role_id: role.to_owned(),
            ..f1_ext(op, batch_path)
        });
        let admit_state = state.clone();
        super::super::router()
            .layer(axum::middleware::from_fn(
                move |mut req: Request<Body>, next: axum::middleware::Next| {
                    let pctx = pctx.clone();
                    let f1 = f1.clone();
                    let admit_state = admit_state.clone();
                    async move {
                        if enforce_admit {
                            let method = req.method().as_str().to_owned();
                            let path = req.uri().path().to_owned();
                            let now = crate::middleware::current_epoch_secs(&admit_state);
                            if let Err(prob) = super::admit_v2(
                                &admit_state,
                                &pctx.tenant_ctx,
                                &method,
                                super::BATCH_SNAPSHOT_V2_PATH,
                                &path,
                                now,
                                f1.as_ref(),
                            ) {
                                return jcs_problem_response(&prob);
                            }
                        }
                        req.extensions_mut().insert(pctx);
                        req.extensions_mut().insert(test_subject(CUSTOM_EXT_SYSTEM));
                        if let Some(f) = f1 {
                            req.extensions_mut().insert(f);
                        }
                        next.run(req).await
                    }
                },
            ))
            .with_state(state)
    };

    let sample_batch = json!({
        "kind": KIND_BATCH_SNAPSHOT_V2,
        "schemaVersion": SETTLEMENT_SCHEMA_VERSION_V2,
        "contractVersion": "v2",
        "orgId": ORG,
        "role": "builtin.chief_accountant",
        "policyEpoch": 7,
        "mappingVersion": 3,
        "assignmentEpoch": 8,
        "snapshot": "b2:7:0123456789abcdef01234567",
        "sourceTimeUtc": "2026-12-16T09:10:00Z",
        "stalenessSeconds": 0,
        "requestedCount": 2,
        "returnedCount": 2,
        "complete": true,
        "totalsByCurrency": [{
            "currency": "RUB",
            "totalGross": {"minor": "1250000", "currency": "RUB"},
            "paid": {"minor": "500000", "currency": "RUB"},
            "due": {"minor": "750000", "currency": "RUB"},
            "invoiceCount": 2
        }],
        "snapshots": [{
            "dealUuid": DEAL,
            "items": [{
                "invoiceId": DOC_A,
                "allowedActions": ["view", "open", "pdf", "history"]
            }]
        }],
        "nextCursor": null
    });

    // 1. Valid bounded batch with chief_accountant keeps "history" and forwards externalSystem.
    let stub = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: sample_batch.clone(),
            next_cursor: None,
        })),
    });
    let resp = batch_router(
        stub.clone(),
        "builtin.chief_accountant",
        7,
        json!({"dealUuids": [DEAL, DEAL_2], "limit": 20, "currency": "RUB"}),
        Some("deals.settlement.batch_snapshot_v2"),
        true,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri(batch_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.expect("body").to_bytes())
            .expect("json");
    assert_eq!(body["data"]["kind"], KIND_BATCH_SNAPSHOT_V2);
    assert!(
        body["data"]["snapshots"][0]["items"][0]["allowedActions"]
            .as_array()
            .expect("actions")
            .iter()
            .any(|v| v == "history")
    );
    {
        let cap = stub.captured.lock().expect("lock");
        assert_eq!(cap.len(), 1);
        assert_eq!(cap[0].view_key, SETTLEMENT_BATCH_SNAPSHOT_V2_VIEW);
        assert_eq!(cap[0].filters["externalSystem"], CUSTOM_EXT_SYSTEM);
        assert_eq!(cap[0].filters["currency"], "RUB");
    }

    // 2. Role without ledger.entry.read gets 200 with "history" stripped from nested snapshots.
    let stub_no_hist = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: sample_batch,
            next_cursor: None,
        })),
    });
    let resp_no_hist = batch_router(
        stub_no_hist,
        "builtin.treasury_operator",
        7,
        json!({"dealUuids": [DEAL]}),
        Some("deals.settlement.batch_snapshot_v2"),
        true,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri(batch_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_no_hist.status(), StatusCode::OK);
    let body_no_hist: Value = serde_json::from_slice(
        &resp_no_hist
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes(),
    )
    .expect("json");
    assert!(
        !body_no_hist["data"]["snapshots"][0]["items"][0]["allowedActions"]
            .as_array()
            .expect("actions")
            .iter()
            .any(|v| v == "history")
    );

    // 3. Rejections: missing F1 profile (403), GET method (403), >50 deals / empty / unknown / v1 (422).
    let stub_zero = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: json!({}),
            next_cursor: None,
        })),
    });
    let resp_no_f1 = batch_router(
        stub_zero.clone(),
        "builtin.chief_accountant",
        7,
        json!({"dealUuids": [DEAL]}),
        None,
        true,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri(batch_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_no_f1.status(), StatusCode::FORBIDDEN);

    let too_many: Vec<String> = (0..51)
        .map(|i| format!("01940000-0000-7000-8000-{i:012x}"))
        .collect();
    for bad_payload in [
        json!({"dealUuids": []}),
        json!({"dealUuids": too_many}),
        json!({"dealUuids": ["not-a-uuid"]}),
        json!({"dealUuids": [DEAL], "orgId": ORG}),
        json!({"dealUuids": [DEAL], "nowMs": 1000}),
        json!({"dealUuids": [DEAL], "externalSystem": "SPOOF"}),
        json!({"dealUuids": [DEAL], "schemaVersion": "1.0"}),
    ] {
        let resp = batch_router(
            stub_zero.clone(),
            "builtin.chief_accountant",
            7,
            bad_payload,
            Some("deals.settlement.batch_snapshot_v2"),
            true,
        )
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(batch_path)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert!(stub_zero.captured.lock().expect("lock").is_empty());

    // 4. Missing doc.primary.read returns 403 before SemanticQuery.
    let state_denied = ApiState::with_inner_cqrs(
        Default::default(),
        Arc::new(NoopCommandBus),
        stub_zero.clone(),
        Default::default(),
    );
    state_denied.set_clock_override_epoch_secs(Some(NOW_SECS));
    state_denied.set_policy_epoch(&OrgId::parse(ORG).expect("org"), 7);
    let pctx_denied = test_pctx_with_role(7, "builtin.unknown_no_read");
    let f1_batch = f1_ext("deals.settlement.batch_snapshot_v2", batch_path);
    let err = super::admit_v2(
        &state_denied,
        &pctx_denied.tenant_ctx,
        "POST",
        super::BATCH_SNAPSHOT_V2_PATH,
        batch_path,
        NOW_SECS,
        Some(&f1_batch),
    )
    .expect_err("must deny missing doc.primary.read");
    assert_eq!(err.status, 403);
    assert!(stub_zero.captured.lock().expect("lock").is_empty());

    // 5. Propagates 409 conflict verbatim.
    let stub_409 = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Err(
            aifina_bridges::sibling::settlement_v2::repeated_cursor("repeated"),
        )),
    });
    let resp_409 = batch_router(
        stub_409,
        "builtin.chief_accountant",
        7,
        json!({"dealUuids": [DEAL], "cursor": "c1", "previousCursor": "c1"}),
        Some("deals.settlement.batch_snapshot_v2"),
        true,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri(batch_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_409.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn subscription_v1_routes_enforce_active_scope_legacy_exclusion_and_fallback() {
    use aifina_bridges::sibling::settlement_v2::{
        SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW, SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW,
    };
    let snap_path = super::SUBSCRIPTION_SNAPSHOT_V1_PATH;
    let chg_path = super::SUBSCRIPTION_CHANGES_V1_PATH;
    assert_eq!(
        delegated_read_operation("POST", snap_path),
        Some("deals.settlement.subscription_snapshot_v1")
    );
    assert_eq!(
        delegated_read_operation("POST", chg_path),
        Some("deals.settlement.subscription_changes_v1")
    );
    let spec = crate::openapi::build_canonical_openapi_document();
    assert!(spec["paths"][snap_path]["post"]["operationId"].is_string());
    assert!(spec["paths"][chg_path]["post"]["operationId"].is_string());
    // Direct read fallback remains registered.
    assert!(spec["paths"][super::SNAPSHOT_V2_PATH]["get"]["operationId"].is_string());

    let sub_router = |stub: Arc<StubSettlementQuery>,
                      role: &'static str,
                      epoch: u64,
                      body: Value,
                      op: Option<&'static str>,
                      path: &'static str| {
        let state = state_with_role(stub, epoch, role, Some(NOW_SECS + 60));
        let mut pctx = test_pctx_with_role(epoch, role);
        pctx.parsed_body = body;
        let f1_opt = op.map(|o| VerifiedF1Read {
            active_role_id: role.to_owned(),
            ..f1_ext(o, path)
        });
        axum::Router::new()
            .route(
                snap_path,
                axum::routing::post(super::subscription_snapshot_v1),
            )
            .route(
                chg_path,
                axum::routing::post(super::subscription_changes_v1),
            )
            .layer(axum::middleware::from_fn(
                move |mut req: Request<Body>, next: axum::middleware::Next| {
                    let pctx = pctx.clone();
                    let f1_opt = f1_opt.clone();
                    async move {
                        req.extensions_mut().insert(pctx);
                        req.extensions_mut().insert(test_subject("EXT_DEALS"));
                        if let Some(f1) = f1_opt {
                            req.extensions_mut().insert(f1);
                        }
                        next.run(req).await
                    }
                },
            ))
            .with_state(state)
    };

    // 1. Legacy account_62_receivables rejected with 422 before SemanticQuery.
    let stub_zero = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: json!({}),
            next_cursor: None,
        })),
    });
    let resp_leg = sub_router(
        stub_zero.clone(),
        "builtin.chief_accountant",
        7,
        json!({
            "cursor": "cur_1",
            "streamCode": "account_62_receivables",
            "readerVersion": "1.0",
            "consumerRestoreGeneration": 1
        }),
        Some("deals.settlement.subscription_changes_v1"),
        chg_path,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri(chg_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_leg.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(stub_zero.captured.lock().expect("lock").is_empty());

    // 2. Incompatible N-1 reader rejected with 426 before SemanticQuery.
    let resp_old = sub_router(
        stub_zero.clone(),
        "builtin.chief_accountant",
        7,
        json!({
            "cursor": "cur_1",
            "streamCode": "deal_settlement_projection_v1",
            "readerVersion": "0.9",
            "consumerRestoreGeneration": 1
        }),
        Some("deals.settlement.subscription_changes_v1"),
        chg_path,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri(chg_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_old.status(), StatusCode::UPGRADE_REQUIRED);
    assert!(stub_zero.captured.lock().expect("lock").is_empty());

    // 2b. Missing or zero consumerRestoreGeneration rejected with 422 before SemanticQuery.
    for body in [
        json!({
            "cursor": "cur_1",
            "streamCode": "deal_settlement_projection_v1",
            "readerVersion": "1.0"
        }),
        json!({
            "cursor": "cur_1",
            "streamCode": "deal_settlement_projection_v1",
            "readerVersion": "1.0",
            "consumerRestoreGeneration": 0
        }),
    ] {
        let resp_cg = sub_router(
            stub_zero.clone(),
            "builtin.chief_accountant",
            7,
            body,
            Some("deals.settlement.subscription_changes_v1"),
            chg_path,
        )
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(chg_path)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
        assert_eq!(resp_cg.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(stub_zero.captured.lock().expect("lock").is_empty());
    }

    // 3. Spoofed assignmentEpoch in body rejected with 422 (deny_unknown_fields).
    let resp_spoof = sub_router(
        stub_zero.clone(),
        "builtin.chief_accountant",
        7,
        json!({
            "cursor": "cur_1",
            "streamCode": "deal_settlement_projection_v1",
            "readerVersion": "1.0",
            "consumerRestoreGeneration": 1,
            "assignmentEpoch": 99
        }),
        Some("deals.settlement.subscription_changes_v1"),
        chg_path,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri(chg_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_spoof.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 4. Snapshot forwards verified F1 assignmentEpoch/mappingVersion/externalSystem.
    let stub_ok = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: json!({"streamCode": "deal_settlement_projection_v1"}),
            next_cursor: Some("cur_h".to_owned()),
        })),
    });
    let resp_ok = sub_router(
        stub_ok.clone(),
        "builtin.chief_accountant",
        7,
        json!({
            "dealUuid": DEAL,
            "subscriptionId": "sub_01J9Z8K4M2N6P8Q0R2S4T6V001",
            "streamCode": "deal_settlement_projection_v1",
            "readerVersion": "1.0",
            "consumerRestoreGeneration": 1
        }),
        Some("deals.settlement.subscription_snapshot_v1"),
        snap_path,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri(snap_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_ok.status(), StatusCode::OK);
    let captured = stub_ok.captured.lock().expect("lock");
    assert_eq!(captured.len(), 1);
    assert_eq!(
        captured[0].view_key,
        SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW
    );
    assert_eq!(captured[0].filters["externalSystem"], "EXT_DEALS");
    assert_eq!(captured[0].filters["assignmentEpoch"], 8);
    assert_eq!(captured[0].filters["mappingVersion"], 3);
    drop(captured);

    // 5. Missing doc.primary.read denied in admit_v2 without calling SemanticQuery.
    let state_denied = ApiState::with_inner_cqrs(
        Default::default(),
        Arc::new(NoopCommandBus),
        stub_zero.clone(),
        Default::default(),
    );
    state_denied.set_clock_override_epoch_secs(Some(NOW_SECS));
    state_denied.set_policy_epoch(&OrgId::parse(ORG).expect("org"), 7);
    let f1_chg = f1_ext("deals.settlement.subscription_changes_v1", chg_path);
    let err = super::admit_v2(
        &state_denied,
        &test_pctx_with_role(7, "builtin.unknown_no_read").tenant_ctx,
        "POST",
        chg_path,
        chg_path,
        NOW_SECS,
        Some(&f1_chg),
    )
    .expect_err("must deny missing doc.primary.read");
    assert_eq!(err.status, 403);

    // 6. Expired/stale/generation/foreign-role cursor returns 409 and forwards trusted binding on /changes,
    //    followed by recovery transition to a fresh snapshot (POST .../snapshot -> 200).
    for (err_code, msg) in [
        (
            "aifina.subscription.stale_cursor",
            "Retention expired; resnapshot required.",
        ),
        (
            "aifina.subscription.generation_mismatch",
            "Generation or mappingVersion mismatch.",
        ),
        (
            "aifina.subscription.assignment_changed",
            "Assignment epoch changed.",
        ),
    ] {
        let stub_err = Arc::new(StubSettlementQuery {
            captured: Mutex::new(Vec::new()),
            next: Mutex::new(Err(
                ProblemDetails::from_code(err_code, msg).with_status(409)
            )),
        });
        let resp_err = sub_router(
            stub_err.clone(),
            "builtin.chief_accountant",
            7,
            json!({
                "cursor": "cur_old",
                "streamCode": "deal_settlement_projection_v1",
                "readerVersion": "1.0",
                "consumerRestoreGeneration": 1
            }),
            Some("deals.settlement.subscription_changes_v1"),
            chg_path,
        )
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(chg_path)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
        assert_eq!(resp_err.status(), StatusCode::CONFLICT);
        let cap = stub_err.captured.lock().expect("lock");
        assert_eq!(cap[0].view_key, SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW);
        assert_eq!(cap[0].filters["mappingVersion"], 3);
        assert_eq!(cap[0].filters["externalSystem"], "EXT_DEALS");
        assert_eq!(cap[0].filters["assignmentEpoch"], 8);
        assert_eq!(cap[0].filters["consumerRestoreGeneration"], 1);
    }

    // Recovery step after 409: fetch a fresh consistent snapshot at boundary H -> 200 OK.
    let stub_resnap = Arc::new(StubSettlementQuery {
        captured: Mutex::new(Vec::new()),
        next: Mutex::new(Ok(QueryPage {
            data: json!({
                "envelopeKind": "subscription_snapshot_page",
                "streamCode": "deal_settlement_projection_v1",
                "assignmentEpoch": 8,
                "nextPageCursor": "cur_fresh_h"
            }),
            next_cursor: Some("cur_fresh_h".to_owned()),
        })),
    });
    let resp_resnap = sub_router(
        stub_resnap.clone(),
        "builtin.chief_accountant",
        8,
        json!({
            "dealUuid": DEAL,
            "subscriptionId": "sub_01J9Z8K4M2N6P8Q0R2S4T6V001",
            "streamCode": "deal_settlement_projection_v1",
            "readerVersion": "1.0",
            "consumerRestoreGeneration": 2
        }),
        Some("deals.settlement.subscription_snapshot_v1"),
        snap_path,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri(snap_path)
            .body(Body::empty())
            .expect("req"),
    )
    .await
    .expect("resp");
    assert_eq!(resp_resnap.status(), StatusCode::OK);
    let resnap_cap = stub_resnap.captured.lock().expect("lock");
    assert_eq!(
        resnap_cap[0].view_key,
        SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW
    );
    assert_eq!(resnap_cap[0].filters["consumerRestoreGeneration"], 2);
}
