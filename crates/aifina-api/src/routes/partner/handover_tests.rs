//! Unit and Axum HTTP router tests for I38 owner handover confirmation binding,
//! Z96 negative roles / stale bindings, Z97 503 reporting, and rollback pause.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::middleware::RlsPrologue8Guc;
use crate::router::{ApiConfig, PartnerSessionBinding};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_licensing::{
    AxlicIssuerService, FundingMode, PlaneCQuotasV1, TarifflerSignedSnapshotV1,
    TarifflerSnapshotPayloadV1, TrustedKeyRing,
};
use aifina_partners::client_handover::{DurableHandoverRecord, HandoverTarifflerSnapshotProvider};
use aifina_ports::{CommandBus, CommandReceipt};
use aifina_store_pg::{PgPartnerHandoverRepository, PlacementRouter};
use axum::http::{Request, StatusCode};
use ed25519_dalek::SigningKey;
use http_body_util::BodyExt;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const TEST_TENANT: &str = "ten_01J00000000000000000000001";
const TEST_ORG_O: &str = "org_01J00000000000000000000001";
const TEST_ORG_B: &str = "org_01J00000000000000000000002";
const TEST_ACTOR: &str = "usr_01J00000000000000000000001";
const TEST_SESSION: &str = "ses_01J00000000000000000000001";
const TEST_FIRM_C: &str = "prt_01J00000000000000000000001";
const TEST_FIRM_H: &str = "prt_01J00000000000000000000002";
const TEST_GRANT_C: &str = "grt_01J00000000000000000000001";
const TEST_GRANT_H: &str = "grt_01J00000000000000000000002";

struct CountingCommandBus {
    calls: Arc<AtomicUsize>,
}

impl CommandBus for CountingCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 200,
                data: json!({ "ok": true }),
                idempotency_replayed: false,
            })
        })
    }
}

struct StubHandoverCp {
    owner_and_eio: bool,
    active: Option<ActiveEngagementBinding>,
}

impl HandoverControlPlane for StubHandoverCp {
    fn verify_owner_and_eio<'a>(
        &'a self,
        _org_id: &'a str,
        _actor_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, PartnerError>> {
        let ok = self.owner_and_eio;
        Box::pin(async move { Ok(ok) })
    }

    fn active_engagement_binding<'a>(
        &'a self,
        _org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<ActiveEngagementBinding>, PartnerError>> {
        let active = self.active.clone();
        Box::pin(async move { Ok(active) })
    }
}

struct StubEpochLookup {
    max_epoch: Option<i64>,
}

impl EngagementEpochLookup for StubEpochLookup {
    fn live_max_engagement_epoch<'a>(
        &'a self,
        _org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<i64>, PartnerError>> {
        let ep = self.max_epoch;
        Box::pin(async move { Ok(ep) })
    }
}

struct StubSnapshotProvider {
    snapshot: TarifflerSignedSnapshotV1,
}

impl HandoverTarifflerSnapshotProvider for StubSnapshotProvider {
    fn snapshot_for_handover<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<TarifflerSignedSnapshotV1, PartnerError>> {
        let snap = self.snapshot.clone();
        Box::pin(async move { Ok(snap) })
    }
}

fn active_engagement() -> ActiveEngagementBinding {
    ActiveEngagementBinding {
        partner_firm_id: TEST_FIRM_C.to_owned(),
        grant_id: TEST_GRANT_C.to_owned(),
        engagement_epoch: 4,
    }
}

fn make_state_with_bus() -> (Arc<ApiState>, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
    state.command_bus = Arc::new(CountingCommandBus {
        calls: Arc::clone(&calls),
    });
    (Arc::new(state), calls)
}

fn make_lazy_handover_repo() -> Arc<PgPartnerHandoverRepository> {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    let router = Arc::new(PlacementRouter::with_control_plane(pool.clone()));
    Arc::new(PgPartnerHandoverRepository::new(pool, router))
}

fn make_test_issuer() -> Arc<AxlicIssuerService> {
    let issuer_sk = SigningKey::from_bytes(&[0x55u8; 32]);
    let trf_sk = SigningKey::from_bytes(&[0x44u8; 32]);
    let mut ring = TrustedKeyRing::empty();
    ring.insert("trf-test-2026", trf_sk.verifying_key());
    Arc::new(AxlicIssuerService::new(
        "axioma-lic-ed25519-2026-q4",
        issuer_sk,
        ring,
    ))
}

fn make_test_snapshot_provider() -> Arc<dyn HandoverTarifflerSnapshotProvider> {
    let trf_sk = SigningKey::from_bytes(&[0x44u8; 32]);
    let snapshot = AxlicIssuerService::sign_tariffler_snapshot(
        "trf-test-2026",
        &trf_sk,
        TarifflerSnapshotPayloadV1 {
            schema: "entitlement.snapshot.v1".to_owned(),
            product_code: None,
            edition: None,
            account_id: "acc_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            assignment_revision_id: "trf_rev_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            policy_epoch: 1,
            funding_mode: FundingMode::SelfPay,
            active_slots: BTreeSet::from(["app:accounting".to_owned()]),
            slot_paid_through: Some(BTreeMap::from([(
                "app:accounting".to_owned(),
                "2027-12".to_owned(),
            )])),
            airgap_local_ai_ed25519_pub: None,
            quotas: PlaneCQuotasV1 {
                max_active_orgs: Some(1),
                max_concurrent_seats: Some(25),
                max_active_venues: None,
                max_storage_bytes: "1073741824".to_owned(),
                monthly_ai_credits_minor: "100000".to_owned(),
                extra_quotas: BTreeMap::new(),
            },
            scope_key: None,
            scope_attrs: None,
        },
    )
    .expect("sign test snapshot");
    Arc::new(StubSnapshotProvider { snapshot })
}

fn make_pctx(
    actor_kind: ActorKind,
    org_id: &str,
    role_id: &str,
    with_proof: bool,
    partner_binding: Option<PartnerSessionBinding>,
) -> PipelineRequestContext {
    let tid = TenantId::parse(TEST_TENANT).expect("tenant id");
    let oid = OrgId::parse(org_id).expect("org id");
    let aid = ActorId::parse(TEST_ACTOR).expect("actor id");
    let sid = SessionId::parse(TEST_SESSION).expect("session id");
    let tenant_ctx = TenantCtx {
        tenant_id: tid,
        org_id: oid,
        actor_id: aid.clone(),
        actor_kind,
        session_id: sid.clone(),
        active_role_id: role_id.to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let rls_prologue = RlsPrologue8Guc {
        tenant_id: TEST_TENANT.to_owned(),
        org_id: org_id.to_owned(),
        actor_id: TEST_ACTOR.to_owned(),
        active_persona: role_id.to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    };
    let human_actor_proof = with_proof.then(|| aifina_ports::HumanActorProof {
        actor_user_id: aid,
        session_id: sid,
        proof_token: "proof_test_token".to_owned(),
        issued_at_epoch_seconds: 1_760_000_000,
        max_age_seconds: 3600,
    });
    PipelineRequestContext {
        tenant_ctx,
        rls_prologue,
        parsed_body: Value::Null,
        traceparent: "00-0123456789abcdef0123456789abcdef-0123456789abcdef-01".to_owned(),
        idempotency_claim: None,
        human_actor_proof,
        held_shared_pod_permit: false,
        partner_binding,
        partner_context: None,
        distributed_epochs: None,
    }
}

async fn send_handover(
    router: Router,
    path_org: &str,
    pctx: PipelineRequestContext,
    body: &'static [u8],
) -> (StatusCode, Value, Vec<u8>) {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/partner/clients/{path_org}/handover"))
        .header("content-type", "application/json")
        .extension(pctx)
        .body(Body::from(body))
        .expect("build request");
    let resp = router.oneshot(req).await.expect("router response");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("body collect")
        .to_bytes()
        .to_vec();
    let val: Value = serde_json::from_slice(&bytes).expect("json response");
    (status, val, bytes)
}

#[test]
fn z96_confirmation_binding_rejects_missing_spoofed_and_stale_engagement() {
    let active = active_engagement();

    assert_eq!(
        validate_confirmation_and_binding(b"", Some(&active))
            .unwrap_err()
            .code,
        "aifina.partner.handover_confirmation_required"
    );
    assert_eq!(
        validate_confirmation_and_binding(br#"{"isVerifiedEio":true}"#, Some(&active))
            .unwrap_err()
            .code,
        "aifina.partner.handover_confirmation_required"
    );
    assert_eq!(
        validate_confirmation_and_binding(
            br#"{"confirmedByOwner":false,"isVerifiedEio":true}"#,
            Some(&active)
        )
        .unwrap_err()
        .code,
        "aifina.partner.handover_confirmation_required"
    );
    assert_eq!(
        validate_confirmation_and_binding(
            br#"{"confirmedByOwner":true,"intent":"TRANSFER_DATA"}"#,
            Some(&active)
        )
        .unwrap_err()
        .code,
        "aifina.partner.handover_invalid_intent"
    );

    for stale in [
        br#"{"confirmedByOwner":true,"expectedPartnerFirmId":"prt_other"}"#.as_slice(),
        br#"{"confirmedByOwner":true,"expectedGrantId":"grt_other"}"#.as_slice(),
        br#"{"confirmedByOwner":true,"expectedEngagementEpoch":3}"#.as_slice(),
    ] {
        let err = validate_confirmation_and_binding(stale, Some(&active)).unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.partner.handover_binding_stale")
        );
    }

    let ok = validate_confirmation_and_binding(
        format!(
            r#"{{"confirmedByOwner":true,"intent":"TERMINATE_PARTNER_HANDOVER","expectedPartnerFirmId":"{TEST_FIRM_C}","expectedGrantId":"{TEST_GRANT_C}","expectedEngagementEpoch":4,"isVerifiedEio":true}}"#
        )
        .as_bytes(),
        Some(&active),
    )
    .expect("valid owner confirmation");
    assert!(ok.confirmed_by_owner);
    assert_eq!(ok.expected_engagement_epoch, Some(4));
}

#[tokio::test]
async fn z96_handover_router_denies_negative_roles_and_missing_proof_before_dispatch() {
    let (state, calls) = make_state_with_bus();
    let valid_body = br#"{"confirmedByOwner":true,"intent":"TERMINATE_PARTNER_HANDOVER"}"#;
    let partner_binding = PartnerSessionBinding {
        partner_firm_id: TEST_FIRM_C.to_owned(),
        assignment_epoch: 1,
        engagement_epoch: 4,
        lane_role: None,
    };

    let cases = [
        (
            "ai_actor",
            TEST_ORG_O,
            make_pctx(ActorKind::Ai, TEST_ORG_O, "builtin.owner", true, None),
            valid_body.as_slice(),
            StatusCode::FORBIDDEN,
            "aifina.auth.ai_execution_forbidden",
        ),
        (
            "cross_tenant_owner_b",
            TEST_ORG_O,
            make_pctx(ActorKind::Human, TEST_ORG_B, "builtin.owner", true, None),
            valid_body.as_slice(),
            StatusCode::FORBIDDEN,
            "axioma.auth.permission_denied",
        ),
        (
            "partner_staff_session",
            TEST_ORG_O,
            make_pctx(
                ActorKind::Human,
                TEST_ORG_O,
                "builtin.owner",
                true,
                Some(partner_binding),
            ),
            valid_body.as_slice(),
            StatusCode::FORBIDDEN,
            "axioma.auth.permission_denied",
        ),
        (
            "non_owner_accountant",
            TEST_ORG_O,
            make_pctx(
                ActorKind::Human,
                TEST_ORG_O,
                "builtin.chief_accountant",
                true,
                None,
            ),
            valid_body.as_slice(),
            StatusCode::FORBIDDEN,
            "axioma.auth.permission_denied",
        ),
        (
            "owner_without_human_proof",
            TEST_ORG_O,
            make_pctx(ActorKind::Human, TEST_ORG_O, "builtin.owner", false, None),
            valid_body.as_slice(),
            StatusCode::FORBIDDEN,
            "aifina.auth.human_confirmation_required",
        ),
        (
            "empty_body",
            TEST_ORG_O,
            make_pctx(ActorKind::Human, TEST_ORG_O, "builtin.owner", true, None),
            b"".as_slice(),
            StatusCode::FORBIDDEN,
            "aifina.partner.handover_confirmation_required",
        ),
        (
            "spoofed_eio_without_confirmation",
            TEST_ORG_O,
            make_pctx(ActorKind::Human, TEST_ORG_O, "builtin.owner", true, None),
            br#"{"confirmedByOwner":false,"isVerifiedEio":true}"#.as_slice(),
            StatusCode::FORBIDDEN,
            "aifina.partner.handover_confirmation_required",
        ),
        (
            "wrong_intent",
            TEST_ORG_O,
            make_pctx(ActorKind::Human, TEST_ORG_O, "builtin.owner", true, None),
            br#"{"confirmedByOwner":true,"intent":"TRANSFER_DATA"}"#.as_slice(),
            StatusCode::BAD_REQUEST,
            "aifina.partner.handover_invalid_intent",
        ),
    ];

    for (label, path_org, pctx, body, expected_status, expected_code) in cases {
        let router = handover_router().with_state(Arc::clone(&state));
        let (st, val, _) = send_handover(router, path_org, pctx, body).await;
        assert_eq!(st, expected_status, "case {label}: {val}");
        assert_eq!(val["code"], expected_code, "case {label}: {val}");
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "CommandBus MUST NOT be invoked for any rejected Z96 role or confirmation"
    );
}

#[tokio::test]
async fn z97_handover_router_reports_missing_services_with_no_sla() {
    let valid_body = br#"{"confirmedByOwner":true,"intent":"TERMINATE_PARTNER_HANDOVER"}"#;

    // 1. Missing handover_repository
    {
        let (state, calls) = make_state_with_bus();
        let router = handover_router().with_state(state);
        let (st, val, raw) = send_handover(
            router,
            TEST_ORG_O,
            make_pctx(ActorKind::Human, TEST_ORG_O, "builtin.owner", true, None),
            valid_body,
        )
        .await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(val["unavailableStep"], "handover_repository");
        assert_eq!(val["phase"], "before_dispatch");
        assert_eq!(val["commandDispatched"], false);
        assert!(val["supportChannel"].is_null());
        assert_eq!(val["serviceNotice"], "support_unavailable_no_sla");
        assert_eq!(
            aifina_core::canonicalize_jcs_bytes(&val).expect("jcs"),
            raw,
            "problem body must be RFC 8785 JCS canonical"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    // 2. Missing axlic_issuer
    {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        state.command_bus = Arc::new(CountingCommandBus {
            calls: Arc::clone(&calls),
        });
        state.partner_handover_repo = Some(make_lazy_handover_repo());
        let router = handover_router().with_state(Arc::new(state));
        let (st, val, _) = send_handover(
            router,
            TEST_ORG_O,
            make_pctx(ActorKind::Human, TEST_ORG_O, "builtin.owner", true, None),
            valid_body,
        )
        .await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(val["unavailableStep"], "axlic_issuer");
        assert_eq!(val["phase"], "before_dispatch");
        assert_eq!(val["commandDispatched"], false);
        assert_eq!(val["serviceNotice"], "support_unavailable_no_sla");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    // 3. Missing entitlement_snapshot
    {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        state.command_bus = Arc::new(CountingCommandBus {
            calls: Arc::clone(&calls),
        });
        state.partner_handover_repo = Some(make_lazy_handover_repo());
        state.axlic_issuer = Some(make_test_issuer());
        let router = handover_router().with_state(Arc::new(state));
        let (st, val, _) = send_handover(
            router,
            TEST_ORG_O,
            make_pctx(ActorKind::Human, TEST_ORG_O, "builtin.owner", true, None),
            valid_body,
        )
        .await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(val["unavailableStep"], "entitlement_snapshot");
        assert_eq!(val["phase"], "before_dispatch");
        assert_eq!(val["commandDispatched"], false);
        assert_eq!(val["serviceNotice"], "support_unavailable_no_sla");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn z96_z97_pre_dispatch_checks_binding_drift_epoch_fail_closed_and_pause() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
    state.command_bus = Arc::new(CountingCommandBus {
        calls: Arc::clone(&calls),
    });
    state.axlic_issuer = Some(make_test_issuer());
    state.partner_handover_snapshot_provider = Some(make_test_snapshot_provider());
    let state = Arc::new(state);
    let owner = || make_pctx(ActorKind::Human, TEST_ORG_O, "builtin.owner", true, None);
    let no_support = HandoverRuntimeFlags {
        paused: false,
        support_channel: None,
    };
    let with_support = HandoverRuntimeFlags {
        paused: true,
        support_channel: Some("https://support.example/ticket".to_owned()),
    };

    // Pause rollback kill-switch with and without support channel.
    for (flags, expected_notice, expect_null_channel) in [
        (
            &HandoverRuntimeFlags {
                paused: true,
                support_channel: None,
            },
            "support_unavailable_no_sla",
            true,
        ),
        (&with_support, "support_channel_available", false),
    ] {
        let resp = run_pre_dispatch_checks(
            &state,
            &owner(),
            TEST_ORG_O,
            &Bytes::from_static(br#"{"confirmedByOwner":true}"#),
            None,
            None,
            flags,
        )
        .await
        .expect_err("paused handover must fail");
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = resp.into_body().collect().await.expect("body").to_bytes();
        let val: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(val["code"], "aifina.partner.handover_paused");
        assert_eq!(val["unavailableStep"], "handover_paused");
        assert_eq!(val["phase"], "before_dispatch");
        assert_eq!(val["commandDispatched"], false);
        assert_eq!(val["serviceNotice"], expected_notice);
        assert_eq!(val["supportChannel"].is_null(), expect_null_channel);
    }

    // Server-side owner/EIO rejection.
    let cp_not_owner = StubHandoverCp {
        owner_and_eio: false,
        active: Some(active_engagement()),
    };
    let resp = run_pre_dispatch_checks(
        &state,
        &owner(),
        TEST_ORG_O,
        &Bytes::from_static(br#"{"confirmedByOwner":true}"#),
        Some(&cp_not_owner),
        None,
        &no_support,
    )
    .await
    .expect_err("non-EIO owner must fail");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Live binding drift for firm, grant, and engagement epoch -> 409.
    let cp_active = StubHandoverCp {
        owner_and_eio: true,
        active: Some(active_engagement()),
    };
    let epoch_match = StubEpochLookup { max_epoch: Some(4) };
    for stale_body in [
        format!(
            r#"{{"confirmedByOwner":true,"expectedPartnerFirmId":"{TEST_FIRM_H}","expectedGrantId":"{TEST_GRANT_C}","expectedEngagementEpoch":4}}"#
        ),
        format!(
            r#"{{"confirmedByOwner":true,"expectedPartnerFirmId":"{TEST_FIRM_C}","expectedGrantId":"{TEST_GRANT_H}","expectedEngagementEpoch":4}}"#
        ),
        format!(
            r#"{{"confirmedByOwner":true,"expectedPartnerFirmId":"{TEST_FIRM_C}","expectedGrantId":"{TEST_GRANT_C}","expectedEngagementEpoch":3}}"#
        ),
    ] {
        let resp = run_pre_dispatch_checks(
            &state,
            &owner(),
            TEST_ORG_O,
            &Bytes::from(stale_body.into_bytes()),
            Some(&cp_active),
            Some(&epoch_match),
            &no_support,
        )
        .await
        .expect_err("stale binding must return 409");
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let bytes = resp.into_body().collect().await.expect("body").to_bytes();
        let val: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(val["code"], "aifina.partner.handover_binding_stale");
    }

    // Missing active engagement when binding pinned -> 409; unpinned replay -> Ok.
    let cp_none = StubHandoverCp {
        owner_and_eio: true,
        active: None,
    };
    let pinned_body = Bytes::from(format!(
        r#"{{"confirmedByOwner":true,"expectedPartnerFirmId":"{TEST_FIRM_C}"}}"#
    ));
    let resp = run_pre_dispatch_checks(
        &state,
        &owner(),
        TEST_ORG_O,
        &pinned_body,
        Some(&cp_none),
        Some(&epoch_match),
        &no_support,
    )
    .await
    .expect_err("missing active engagement must return 409 when pinned");
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    let replay_ok = run_pre_dispatch_checks(
        &state,
        &owner(),
        TEST_ORG_O,
        &Bytes::from_static(br#"{"confirmedByOwner":true,"intent":"TERMINATE_PARTNER_HANDOVER"}"#),
        Some(&cp_none),
        None,
        &no_support,
    )
    .await;
    assert!(
        replay_ok.is_ok(),
        "unpinned idempotent crash-resume/replay must proceed to CP lookup"
    );

    // Fail-closed: expectedEngagementEpoch pinned while epoch_repo == None -> 503.
    let matching_body = Bytes::from(format!(
        r#"{{"confirmedByOwner":true,"expectedPartnerFirmId":"{TEST_FIRM_C}","expectedGrantId":"{TEST_GRANT_C}","expectedEngagementEpoch":4}}"#
    ));
    let resp = run_pre_dispatch_checks(
        &state,
        &owner(),
        TEST_ORG_O,
        &matching_body,
        Some(&cp_active),
        None,
        &no_support,
    )
    .await
    .expect_err("missing epoch_repo must fail closed with 503");
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let val: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(val["unavailableStep"], "engagement_epoch_repository");
    assert_eq!(val["commandDispatched"], false);
    assert_eq!(val["phase"], "before_dispatch");

    // Drifted or missing max engagement epoch -> 409.
    for ep in [Some(5), None] {
        let lookup = StubEpochLookup { max_epoch: ep };
        let resp = run_pre_dispatch_checks(
            &state,
            &owner(),
            TEST_ORG_O,
            &matching_body,
            Some(&cp_active),
            Some(&lookup),
            &no_support,
        )
        .await
        .expect_err("drifted/missing max epoch must return 409");
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let bytes = resp.into_body().collect().await.expect("body").to_bytes();
        let val: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(val["code"], "aifina.partner.handover_binding_stale");
    }

    // Exact match passes.
    let ok = run_pre_dispatch_checks(
        &state,
        &owner(),
        TEST_ORG_O,
        &matching_body,
        Some(&cp_active),
        Some(&epoch_match),
        &no_support,
    )
    .await;
    assert!(ok.is_ok(), "matching binding and epoch must pass");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "CommandBus MUST NOT be invoked during pre-dispatch checks"
    );
}

#[test]
fn z97_unavailable_services_and_post_dispatch_separation() {
    for step in [
        "handover_repository",
        "axlic_issuer",
        "entitlement_snapshot",
        "engagement_epoch_repository",
        "handover_paused",
    ] {
        let (st, no_sup) = unavailable_response(
            "aifina.partner.service_unavailable",
            step,
            None,
            "missing dependency",
        );
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(no_sup["phase"], "before_dispatch");
        assert_eq!(no_sup["commandDispatched"], false);
        assert_eq!(no_sup["unavailableStep"], step);
        assert!(no_sup["supportChannel"].is_null());
        assert_eq!(no_sup["serviceNotice"], "support_unavailable_no_sla");

        let (_, with_sup) = unavailable_response(
            "aifina.partner.service_unavailable",
            step,
            Some("https://support.example/ticket"),
            "missing dependency",
        );
        assert_eq!(with_sup["supportChannel"], "https://support.example/ticket");
        assert_eq!(with_sup["serviceNotice"], "support_channel_available");
    }

    let prob =
        ProblemDetails::from_code("aifina.partner.backend", "saga interrupted").with_status(503);
    let (st, post) = post_dispatch_failure(&prob, "h4-key");
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(post["phase"], "after_dispatch");
    assert_eq!(post["commandDispatched"], true);
    assert_eq!(post["lastConfirmedStep"], "command_receipt_registered");
    assert_eq!(post["idempotencyKey"], "h4-key");
}
