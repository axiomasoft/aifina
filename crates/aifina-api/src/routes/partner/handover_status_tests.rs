//! Unit and Axum HTTP router tests for `I43a` read-only handover progress endpoint
//! (`GET /api/v1/partner/clients/{clientOrgId}/handover/status`, Z97/Z98/Z100/Z101/Z102).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::middleware::RlsPrologue8Guc;
use crate::router::{ApiConfig, PartnerSessionBinding};
use aifina_core::{ActorId, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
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
const TEST_HANDOVER_ID: &str = "hnd_01J00000000000000000000001";

struct StubCp {
    owner_and_eio: bool,
    active: Option<ActiveEngagementBinding>,
}

impl HandoverControlPlane for StubCp {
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

struct StubStatusReader {
    rows: Vec<HandoverStatusSnapshot>,
    receipt: Option<HandoverCommandReceiptSummary>,
    receipt_error: Option<String>,
    calls: Arc<AtomicUsize>,
}

impl HandoverStatusReader for StubStatusReader {
    fn read_status_snapshot<'a>(
        &'a self,
        org_id: &'a str,
        idempotency_key: Option<&'a str>,
        handover_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<HandoverStatusSnapshot>, PartnerError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let found = self
            .rows
            .iter()
            .find(|r| {
                r.org_id == org_id
                    && handover_id.is_none_or(|id| r.handover_id == id)
                    && idempotency_key.is_none_or(|k| r.idempotency_key == k)
            })
            .cloned()
            .map(|mut r| {
                r.is_latest_history_lookup = handover_id.is_none() && idempotency_key.is_none();
                r
            });
        Box::pin(async move { Ok(found) })
    }

    fn read_command_receipt<'a>(
        &'a self,
        org_id: &'a str,
        _tenant_account_id: &'a str,
        _actor_id: &'a str,
        _idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<HandoverCommandReceiptSummary>, PartnerError>> {
        let _ = org_id;
        let err = self.receipt_error.clone();
        let rcpt = self.receipt.clone();
        Box::pin(async move {
            if let Some(msg) = err {
                Err(PartnerError::Backend(msg))
            } else {
                Ok(rcpt)
            }
        })
    }
}

fn make_pctx(
    actor_kind: ActorKind,
    org_id: &str,
    role_id: &str,
    partner_binding: Option<PartnerSessionBinding>,
) -> PipelineRequestContext {
    let tid = TenantId::parse(TEST_TENANT).expect("tenant id");
    let oid = OrgId::parse(org_id).expect("org id");
    let aid = ActorId::parse(TEST_ACTOR).expect("actor id");
    let sid = SessionId::parse(TEST_SESSION).expect("session id");
    PipelineRequestContext {
        tenant_ctx: TenantCtx {
            tenant_id: tid,
            org_id: oid,
            actor_id: aid,
            actor_kind,
            session_id: sid,
            active_role_id: role_id.to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        },
        rls_prologue: RlsPrologue8Guc {
            tenant_id: TEST_TENANT.to_owned(),
            org_id: org_id.to_owned(),
            actor_id: TEST_ACTOR.to_owned(),
            active_persona: role_id.to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch: 1,
        },
        parsed_body: Value::Null,
        traceparent: "00-0123456789abcdef0123456789abcdef-0123456789abcdef-01".to_owned(),
        idempotency_claim: None,
        human_actor_proof: None,
        held_shared_pod_permit: false,
        partner_binding,
        partner_context: None,
        distributed_epochs: None,
    }
}

fn make_snapshot(
    org_id: &str,
    idempotency_key: &str,
    status: &str,
    kek_result_jcs: &str,
    mchd_status: &str,
    grace_basis_status: &str,
) -> HandoverStatusSnapshot {
    HandoverStatusSnapshot {
        handover_id: TEST_HANDOVER_ID.to_owned(),
        org_id: org_id.to_owned(),
        tenant_account_id: "acc_01J00000000000000000000001".to_owned(),
        partner_firm_id: TEST_FIRM_C.to_owned(),
        revoked_grant_id: TEST_GRANT_C.to_owned(),
        old_engagement_epoch: 4,
        new_engagement_epoch: 5,
        initiated_by_actor_id: TEST_ACTOR.to_owned(),
        idempotency_key: idempotency_key.to_owned(),
        intent: "TERMINATE_PARTNER_HANDOVER".to_owned(),
        mchd_revoke_task_id: "tsk_01J00000000000000000000001".to_owned(),
        mchd_task_status: mchd_status.to_owned(),
        pod_revoked: true,
        kek_rewrapped: true,
        direct_axlic_id: Some("lic_01J00000000000000000000001".to_owned()),
        status: status.to_owned(),
        grace_basis_status: grace_basis_status.to_owned(),
        basis_started_at_secs: Some(1_796_600_000),
        grace_until_secs: if grace_basis_status == "SUSPENDED_NO_BASIS" {
            None
        } else {
            Some(1_797_809_600)
        },
        grant_grace_secs: if grace_basis_status == "SUSPENDED_NO_BASIS" {
            None
        } else {
            Some(1_797_809_600)
        },
        paid_through_secs: Some(1_799_192_000),
        outbox_steps: vec![
            HandoverOutboxStepDetail {
                step_name: "DIRECT_AXLIC_ISSUE".to_owned(),
                status: if grace_basis_status == "GRANTED" {
                    "COMPLETED"
                } else {
                    "PENDING"
                }
                .to_owned(),
                result_jcs: "{}".to_owned(),
                new_engagement_epoch: 5,
                attempt_count: 1,
            },
            HandoverOutboxStepDetail {
                step_name: "KEK_REWRAP".to_owned(),
                status: "COMPLETED".to_owned(),
                result_jcs: kek_result_jcs.to_owned(),
                new_engagement_epoch: 5,
                attempt_count: 1,
            },
            HandoverOutboxStepDetail {
                step_name: "POD_REVOKE".to_owned(),
                status: "COMPLETED".to_owned(),
                result_jcs: "{\"ok\":true}".to_owned(),
                new_engagement_epoch: 5,
                attempt_count: 1,
            },
        ],
        is_latest_history_lookup: false,
    }
}

async fn decode_response(resp: Response<Body>) -> (StatusCode, Value) {
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let val = serde_json::from_slice(&bytes).expect("json body");
    (status, val)
}

#[tokio::test]
async fn z97_status_router_denies_negative_roles_and_reports_missing_repo_without_sla() {
    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));

    // Missing handover repository -> 503 with explicit unavailableStep and no SLA promise.
    let router = super::super::handover::handover_router().with_state(Arc::clone(&state));
    let req = Request::builder()
        .method("GET")
        .uri(format!(
            "/api/v1/partner/clients/{TEST_ORG_O}/handover/status?idempotencyKey=h4"
        ))
        .extension(make_pctx(ActorKind::Human, TEST_ORG_O, "OWNER", None))
        .body(Body::empty())
        .expect("req");
    let (st, val) = decode_response(router.oneshot(req).await.expect("resp")).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(val["unavailableStep"], "handover_repository");
    assert_eq!(val["phase"], "read_status");
    assert_eq!(val["commandDispatched"], false);
    assert_eq!(val["serviceNotice"], "support_unavailable_no_sla");
    assert_eq!(val["nextSafeAction"], "CONTACT_SUPPORT");

    // Negative roles: partner staff, AI actor, non-owner, cross-org path -> 403.
    let cases = [
        (
            ActorKind::Human,
            TEST_ORG_O,
            "OWNER",
            Some(PartnerSessionBinding {
                partner_firm_id: TEST_FIRM_C.to_owned(),
                assignment_epoch: 1,
                engagement_epoch: 4,
                lane_role: None,
            }),
        ),
        (ActorKind::Ai, TEST_ORG_O, "OWNER", None),
        (ActorKind::Human, TEST_ORG_O, "chief_accountant", None),
        (ActorKind::Human, TEST_ORG_B, "OWNER", None),
    ];
    for (kind, actor_org, role, partner) in cases {
        let router = super::super::handover::handover_router().with_state(Arc::clone(&state));
        let req = Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/partner/clients/{TEST_ORG_O}/handover/status"
            ))
            .extension(make_pctx(kind, actor_org, role, partner))
            .body(Body::empty())
            .expect("req");
        let (st, _) = decode_response(router.oneshot(req).await.expect("resp")).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn z98_z100_status_links_receipt_separates_history_and_keeps_external_pending_open() {
    let calls = Arc::new(AtomicUsize::new(0));
    let reader = StubStatusReader {
        rows: vec![make_snapshot(
            TEST_ORG_O,
            "h4",
            "COMPLETED",
            "{\"rewrapped\":true}",
            "MCHD_REVOKE_PENDING",
            "GRANTED",
        )],
        receipt: Some(HandoverCommandReceiptSummary {
            receipt_id: "rcp_01J00000000000000000000001".to_owned(),
            idempotency_key: "h4:cmd".to_owned(),
            command_type: "partner.client.handover".to_owned(),
            status: "COMPLETED".to_owned(),
            status_code: Some(200),
        }),
        receipt_error: None,
        calls: Arc::clone(&calls),
    };
    let cp_with_h = StubCp {
        owner_and_eio: true,
        active: Some(ActiveEngagementBinding {
            partner_firm_id: TEST_FIRM_H.to_owned(),
            grant_id: TEST_GRANT_H.to_owned(),
            engagement_epoch: 6,
        }),
    };
    let deps_missing_issuer = HandoverDependencyHealth {
        paused: false,
        has_axlic_issuer: false,
        has_snapshot_provider: false,
        has_epoch_repo: true,
        support_channel: None,
    };

    // 1. Exact lookup after lost response (h4): legacy COMPLETED still flags external pending (Z100).
    let (st, val) = decode_response(
        handle_handover_status_inner(
            &make_pctx(ActorKind::Human, TEST_ORG_O, "OWNER", None),
            TEST_ORG_O,
            &HandoverStatusQuery {
                idempotency_key: Some("h4".to_owned()),
                handover_id: None,
            },
            Some(&cp_with_h),
            Some(&reader),
            &deps_missing_issuer,
            1_796_686_400,
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(val["state"], "HANDOVER_FOUND");
    assert_eq!(val["handover"]["handoverId"], TEST_HANDOVER_ID);
    assert_eq!(val["handover"]["isHistoricalOnly"], false);
    assert_eq!(
        val["handover"]["legacyStatusNote"],
        "COMPLETED_WITH_PENDING_EXTERNAL_STEPS"
    );
    assert_eq!(val["externalPending"], true);
    assert_eq!(val["commandReceipt"]["idempotencyKey"], "h4:cmd");
    assert_eq!(val["commandReceipt"]["statusCode"], 200);
    assert_eq!(val["mchdRevocation"]["status"], "MCHD_REVOKE_PENDING");
    assert_eq!(val["mchdRevocation"]["externalConfirmed"], false);
    assert_eq!(val["serviceNotice"], "support_unavailable_no_sla");
    assert_eq!(val["archiveAccessSeparate"], true);
    assert_eq!(val["licenseBasis"]["graceUntilSecs"], 1_797_809_600);
    assert_eq!(val["licenseBasis"]["paidThroughSecs"], 1_799_192_000);
    // Active new firm H is visible separately and not revoked by old firm C history (Z98).
    assert_eq!(val["activeEngagement"]["partnerFirmId"], TEST_FIRM_H);
    assert_eq!(val["unavailableSteps"].as_array().expect("arr").len(), 2);
    let kek_step = val["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|s| s["stepName"] == "KEK_REWRAP")
        .expect("kek step");
    assert_eq!(kek_step["dbStatus"], "COMPLETED");
    assert_eq!(kek_step["effectiveStatus"], "AWAITING_EXECUTOR_RECEIPT");
    assert_eq!(kek_step["receiptConfirmed"], false);

    // 1b. In-progress receipt with NULL status_code omits `statusCode` on wire cleanly.
    let in_progress_reader = StubStatusReader {
        rows: reader.rows.clone(),
        receipt: Some(HandoverCommandReceiptSummary {
            receipt_id: "rcp_01J00000000000000000000002".to_owned(),
            idempotency_key: "h4:cmd".to_owned(),
            command_type: "partner.client.handover".to_owned(),
            status: "IN_PROGRESS".to_owned(),
            status_code: None,
        }),
        receipt_error: None,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let (st_ip, val_ip) = decode_response(
        handle_handover_status_inner(
            &make_pctx(ActorKind::Human, TEST_ORG_O, "OWNER", None),
            TEST_ORG_O,
            &HandoverStatusQuery {
                idempotency_key: Some("h4".to_owned()),
                handover_id: None,
            },
            Some(&cp_with_h),
            Some(&in_progress_reader),
            &deps_missing_issuer,
            1_796_686_400,
        )
        .await,
    )
    .await;
    assert_eq!(st_ip, StatusCode::OK);
    assert_eq!(val_ip["commandReceipt"]["status"], "IN_PROGRESS");
    assert!(val_ip["commandReceipt"].get("statusCode").is_none());

    // 2. Fallback lookup without key/id marks old C record historical-only (Z98).
    let (st_hist, val_hist) = decode_response(
        handle_handover_status_inner(
            &make_pctx(ActorKind::Human, TEST_ORG_O, "OWNER", None),
            TEST_ORG_O,
            &HandoverStatusQuery::default(),
            Some(&cp_with_h),
            Some(&reader),
            &deps_missing_issuer,
            1_796_686_400,
        )
        .await,
    )
    .await;
    assert_eq!(st_hist, StatusCode::OK);
    assert_eq!(val_hist["handover"]["isHistoricalOnly"], true);

    // 3. Org B querying Org O's handoverId gets 404 NOT_FOUND with zero foreign data.
    let (st_b, val_b) = decode_response(
        handle_handover_status_inner(
            &make_pctx(ActorKind::Human, TEST_ORG_B, "OWNER", None),
            TEST_ORG_B,
            &HandoverStatusQuery {
                idempotency_key: None,
                handover_id: Some(TEST_HANDOVER_ID.to_owned()),
            },
            Some(&StubCp {
                owner_and_eio: true,
                active: None,
            }),
            Some(&reader),
            &deps_missing_issuer,
            1_796_686_400,
        )
        .await,
    )
    .await;
    assert_eq!(st_b, StatusCode::NOT_FOUND);
    assert_eq!(val_b["state"], "NOT_FOUND");
    assert!(val_b.get("handover").is_none());

    // 4. Unverified EIO denied even for Owner role (403).
    let (st_eio, _) = decode_response(
        handle_handover_status_inner(
            &make_pctx(ActorKind::Human, TEST_ORG_O, "OWNER", None),
            TEST_ORG_O,
            &HandoverStatusQuery::default(),
            Some(&StubCp {
                owner_and_eio: false,
                active: None,
            }),
            Some(&reader),
            &deps_missing_issuer,
            1_796_686_400,
        )
        .await,
    )
    .await;
    assert_eq!(st_eio, StatusCode::FORBIDDEN);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn z100_z102_verified_kms_receipt_and_suspended_basis_transitions() {
    let reader_kms = StubStatusReader {
        rows: vec![make_snapshot(
            TEST_ORG_O,
            "h5",
            "COMPLETED",
            "{\"receiptId\":\"kms_rcpt_99\",\"ownerReadabilityVerified\":true}",
            "MCHD_REVOKE_PENDING",
            "GRANTED",
        )],
        receipt: None,
        receipt_error: Some("pod read replica offline".to_owned()),
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let deps_ok = HandoverDependencyHealth {
        paused: false,
        has_axlic_issuer: true,
        has_snapshot_provider: true,
        has_epoch_repo: true,
        support_channel: Some("https://support.example.invalid".to_owned()),
    };
    let (st, val) = decode_response(
        handle_handover_status_inner(
            &make_pctx(ActorKind::Human, TEST_ORG_O, "OWNER", None),
            TEST_ORG_O,
            &HandoverStatusQuery {
                idempotency_key: Some("h5".to_owned()),
                handover_id: None,
            },
            Some(&StubCp {
                owner_and_eio: true,
                active: None,
            }),
            Some(&reader_kms),
            &deps_ok,
            1_796_686_400,
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let kek = val["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|s| s["stepName"] == "KEK_REWRAP")
        .expect("kek");
    assert_eq!(kek["effectiveStatus"], "CONFIRMED");
    assert_eq!(kek["receiptConfirmed"], true);
    // MChD revocation still awaits its own external receipt -> externalPending remains true!
    assert_eq!(val["externalPending"], true);
    assert_eq!(val["nextSafeAction"], "WAIT_EXTERNAL_MCHD_RECEIPT");
    assert_eq!(val["serviceNotice"], "support_channel_available");
    assert_eq!(val["unavailableSteps"][0]["step"], "command_receipt");

    // Disabled subscription before handover (E60 / Z102) -> CONTACT_SUPPORT, no grace term.
    let reader_susp = StubStatusReader {
        rows: vec![make_snapshot(
            TEST_ORG_O,
            "h6",
            "INITIATED",
            "{}",
            "MCHD_REVOKE_PENDING",
            "SUSPENDED_NO_BASIS",
        )],
        receipt: None,
        receipt_error: None,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let (st2, val2) = decode_response(
        handle_handover_status_inner(
            &make_pctx(ActorKind::Human, TEST_ORG_O, "OWNER", None),
            TEST_ORG_O,
            &HandoverStatusQuery {
                idempotency_key: Some("h6".to_owned()),
                handover_id: None,
            },
            Some(&StubCp {
                owner_and_eio: true,
                active: None,
            }),
            Some(&reader_susp),
            &deps_ok,
            1_796_686_400,
        )
        .await,
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(
        val2["licenseBasis"]["graceBasisStatus"],
        "SUSPENDED_NO_BASIS"
    );
    assert!(val2["licenseBasis"].get("graceUntilSecs").is_none());
    assert_eq!(val2["nextSafeAction"], "CONTACT_SUPPORT");
}
