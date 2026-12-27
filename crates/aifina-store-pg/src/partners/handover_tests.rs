//! Unit tests for Control Plane client handover binding, SQLSTATE mapping, and DDL guards.

use aifina_partners::PartnerError;
use aifina_partners::client_handover::DurableHandoverRecord;

use super::{
    HANDOVER_INTENT_BINDING, HandoverIntentBinding, handover_target_matches,
    map_cp_handover_sqlstate, resolve_pod_tenant_id, with_handover_binding,
};
use crate::CONTROL_PLANE_P27_PARTNERS_DDL_SQL;

#[test]
fn sqlstate_mapping_separates_authz_conflict_and_backend_errors() {
    let forbidden = map_cp_handover_sqlstate(Some("42501"), "ERR_CP_HANDOVER_FORBIDDEN");
    assert!(matches!(forbidden, PartnerError::HandoverRejected(_)));
    assert_eq!(forbidden.to_problem_details().status, 403);

    let invalid_intent = map_cp_handover_sqlstate(Some("22023"), "ERR_CP_HANDOVER_INVALID_INTENT");
    assert!(matches!(invalid_intent, PartnerError::HandoverRejected(_)));
    assert_eq!(invalid_intent.to_problem_details().status, 403);

    for (code, msg) in [
        ("23505", "ERR_CP_HANDOVER_IDEMPOTENCY_CONFLICT"),
        ("40001", "ERR_CP_HANDOVER_STALE_BINDING"),
        ("P0002", "ERR_CP_NO_ACTIVE_PARTNER_GRANT"),
    ] {
        let err = map_cp_handover_sqlstate(Some(code), msg);
        assert!(
            matches!(err, PartnerError::StaleEngagementConflict(_)),
            "expected StaleEngagementConflict for {code}, got {err:?}"
        );
        assert_eq!(err.to_problem_details().status, 409);
    }

    let backend = map_cp_handover_sqlstate(Some("08006"), "connection failure");
    assert!(matches!(backend, PartnerError::Backend(_)));
    assert_eq!(backend.to_problem_details().status, 503);
}

#[tokio::test]
async fn with_handover_binding_scopes_and_clears_task_local_intent() {
    assert_eq!(
        HANDOVER_INTENT_BINDING
            .try_with(Clone::clone)
            .unwrap_or_default(),
        HandoverIntentBinding::default()
    );

    let binding = HandoverIntentBinding {
        expected_partner_firm_id: Some("prt_01J00000000000000000000001".to_owned()),
        expected_grant_id: Some("grt_01J00000000000000000000001".to_owned()),
        expected_engagement_epoch: Some(4),
        intent: Some("TERMINATE_PARTNER_HANDOVER".to_owned()),
    };

    let observed = with_handover_binding(binding.clone(), async {
        HANDOVER_INTENT_BINDING
            .try_with(Clone::clone)
            .unwrap_or_default()
    })
    .await;
    assert_eq!(observed, binding);

    assert_eq!(
        HANDOVER_INTENT_BINDING
            .try_with(Clone::clone)
            .unwrap_or_default(),
        HandoverIntentBinding::default()
    );
}

#[test]
fn cp_handover_ddl_enforces_lock_and_forbids_cross_key_history_fallback() {
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("FOR UPDATE OF p;"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("ERR_CP_HANDOVER_IDEMPOTENCY_CONFLICT"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("ERR_CP_HANDOVER_STALE_BINDING"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("ERR_CP_NO_ACTIVE_PARTNER_GRANT"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("out_is_replay"));
    assert!(
        !CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("ORDER BY created_at DESC\n        LIMIT 1"),
        "historical handover fallback across different idempotency keys must be removed"
    );
}

#[test]
fn resolve_pod_tenant_id_fails_closed_without_hardcoded_fallback() {
    assert_eq!(
        resolve_pod_tenant_id(
            Some("ten_01J00000000000000000000010"),
            "ten_01J00000000000000000000010",
            "org_01J00000000000000000000010"
        )
        .unwrap(),
        "ten_01J00000000000000000000010"
    );
    assert_eq!(
        resolve_pod_tenant_id(
            Some("acc_01J00000000000000000000010"),
            "acc_01J00000000000000000000010",
            "org_01J00000000000000000000010"
        )
        .unwrap(),
        "ten_01J00000000000000000000010"
    );
    assert!(matches!(
        resolve_pod_tenant_id(
            None,
            "acc_01J00000000000000000000010",
            "org_01J00000000000000000000010"
        ),
        Err(PartnerError::StaleEngagementConflict(_))
    ));
    assert!(matches!(
        resolve_pod_tenant_id(
            Some("acc_01J00000000000000000000020"),
            "acc_01J00000000000000000000010",
            "org_01J00000000000000000000010"
        ),
        Err(PartnerError::StaleEngagementConflict(_))
    ));
    assert!(matches!(
        resolve_pod_tenant_id(
            Some("bad_01J00000000000000000000010"),
            "bad_01J00000000000000000000010",
            "org_01J00000000000000000000010"
        ),
        Err(PartnerError::Backend(_))
    ));
}

#[test]
fn handover_target_matches_rejects_mismatched_target_fields() {
    let base = DurableHandoverRecord {
        handover_id: "hnd_01J00000000000000000000001".to_owned(),
        org_id: "org_01J00000000000000000000010".to_owned(),
        tenant_account_id: "acc_01J00000000000000000000010".to_owned(),
        partner_firm_id: "prt_01J00000000000000000000030".to_owned(),
        revoked_grant_id: "grt_01J00000000000000000000050".to_owned(),
        old_engagement_epoch: 4,
        new_engagement_epoch: 5,
        mchd_revoke_task_id: "tsk_01J00000000000000000000001".to_owned(),
        mchd_task_status: "MCHD_REVOKE_PENDING".to_owned(),
        pod_revoked: false,
        kek_rewrapped: false,
        direct_axlic_id: None,
        status: "INITIATED".to_owned(),
    };
    assert!(handover_target_matches(&base, &base).is_ok());

    let mut bad_org = base.clone();
    bad_org.org_id = "org_01J00000000000000000000020".to_owned();
    assert!(matches!(
        handover_target_matches(&base, &bad_org),
        Err(PartnerError::StaleEngagementConflict(_))
    ));

    let mut bad_epoch = base.clone();
    bad_epoch.new_engagement_epoch = 6;
    assert!(matches!(
        handover_target_matches(&base, &bad_epoch),
        Err(PartnerError::StaleEngagementConflict(_))
    ));

    let mut non_monotonic = base.clone();
    non_monotonic.old_engagement_epoch = 5;
    assert!(matches!(
        handover_target_matches(&base, &non_monotonic),
        Err(PartnerError::StaleEngagementConflict(_))
    ));

    let mut bad_grant = base.clone();
    bad_grant.revoked_grant_id = "grt_01J00000000000000000000051".to_owned();
    assert!(matches!(
        handover_target_matches(&base, &bad_grant),
        Err(PartnerError::StaleEngagementConflict(_))
    ));
}
