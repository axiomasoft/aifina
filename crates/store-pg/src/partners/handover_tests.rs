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

#[test]
fn direct_axlic_commit_classifier_guards_against_overwrite_partial_and_suspension() {
    use super::super::handover_issue::{
        DirectAxlicCommitAction, DirectAxlicPersistedState, GRACE_BASIS_GRANTED,
        GRACE_BASIS_SUSPENDED_NO_BASIS, classify_direct_axlic_commit, compute_last_confirmed_step,
        resolve_consistent_grace_secs,
    };

    let fresh = DirectAxlicPersistedState {
        handover_id: "hnd_01J00000000000000000000010".to_owned(),
        pod_revoked: true,
        kek_rewrapped: true,
        handover_status: "INITIATED".to_owned(),
        grace_basis_status: GRACE_BASIS_GRANTED.to_owned(),
        direct_axlic_id: None,
        direct_axlic_jcs: None,
        outbox_status: "PENDING".to_owned(),
        outbox_result_jcs: "{}".to_owned(),
    };
    assert_eq!(compute_last_confirmed_step(&fresh), "KEK_REWRAP");
    assert_eq!(
        classify_direct_axlic_commit(&fresh, "lic_A", "{\"id\":\"A\"}").unwrap(),
        DirectAxlicCommitAction::CommitFresh
    );

    let confirmed = DirectAxlicPersistedState {
        handover_status: "COMPLETED".to_owned(),
        direct_axlic_id: Some("lic_A".to_owned()),
        direct_axlic_jcs: Some("{\"id\":\"A\"}".to_owned()),
        outbox_status: "COMPLETED".to_owned(),
        outbox_result_jcs: "{\"id\":\"A\"}".to_owned(),
        ..fresh.clone()
    };
    assert_eq!(
        compute_last_confirmed_step(&confirmed),
        "DIRECT_AXLIC_ISSUE"
    );
    assert_eq!(
        classify_direct_axlic_commit(&confirmed, "lic_A", "{\"id\":\"A\"}").unwrap(),
        DirectAxlicCommitAction::NoOpAlreadyConfirmed
    );
    // Differing document MUST NOT overwrite confirmed outcome.
    let overwrite_err = classify_direct_axlic_commit(&confirmed, "lic_B", "{\"id\":\"B\"}")
        .expect_err("must reject differing direct_axlic");
    assert!(matches!(
        overwrite_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    // Partial crash between saving document and marking outbox step.
    let partial_outbox_pending = DirectAxlicPersistedState {
        handover_status: "INITIATED".to_owned(),
        direct_axlic_id: Some("lic_A".to_owned()),
        direct_axlic_jcs: Some("{\"id\":\"A\"}".to_owned()),
        outbox_status: "PENDING".to_owned(),
        outbox_result_jcs: "{}".to_owned(),
        ..fresh.clone()
    };
    assert_eq!(
        compute_last_confirmed_step(&partial_outbox_pending),
        "KEK_REWRAP"
    );
    assert_eq!(
        classify_direct_axlic_commit(&partial_outbox_pending, "lic_A", "{\"id\":\"A\"}").unwrap(),
        DirectAxlicCommitAction::RecoverMissingOutboxMark
    );
    assert!(matches!(
        classify_direct_axlic_commit(&partial_outbox_pending, "lic_B", "{\"id\":\"B\"}"),
        Err(PartnerError::StaleEngagementConflict(_))
    ));

    // Legacy partial record with id but missing JCS is held.
    let partial_missing_jcs = DirectAxlicPersistedState {
        direct_axlic_id: Some("lic_A".to_owned()),
        direct_axlic_jcs: None,
        ..fresh.clone()
    };
    assert!(matches!(
        classify_direct_axlic_commit(&partial_missing_jcs, "lic_A", "{\"id\":\"A\"}"),
        Err(PartnerError::StaleEngagementConflict(_))
    ));

    // Disabled subscription before handover (E60 / Z102) refuses GRACE_FULL write issuance.
    let suspended = DirectAxlicPersistedState {
        grace_basis_status: GRACE_BASIS_SUSPENDED_NO_BASIS.to_owned(),
        ..fresh
    };
    assert!(matches!(
        classify_direct_axlic_commit(&suspended, "lic_A", "{\"id\":\"A\"}"),
        Err(PartnerError::HandoverRejected(_))
    ));

    // Grace boundary consistency check.
    assert_eq!(
        resolve_consistent_grace_secs(
            "hnd_1",
            GRACE_BASIS_GRANTED,
            Some(1_797_809_600),
            Some(1_797_809_600),
            "KEK_REWRAP"
        )
        .unwrap(),
        Some(1_797_809_600)
    );
    assert!(matches!(
        resolve_consistent_grace_secs(
            "hnd_1",
            GRACE_BASIS_GRANTED,
            Some(1_797_809_600),
            Some(1_797_896_000),
            "KEK_REWRAP"
        ),
        Err(PartnerError::StaleEngagementConflict(_))
    ));
    assert_eq!(
        resolve_consistent_grace_secs(
            "hnd_1",
            GRACE_BASIS_SUSPENDED_NO_BASIS,
            None,
            None,
            "KEK_REWRAP"
        )
        .unwrap(),
        None
    );
}

#[test]
fn cp_handover_ddl_includes_grace_basis_and_single_worker_lease_columns() {
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("basis_started_at"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("grace_until_at"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("grace_basis_status"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("SUSPENDED_NO_BASIS"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("LEGACY_STATUTORY_COMPLETION"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("INTERVAL '1209600 seconds'"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("claimed_by_worker_id"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("lease_expires_at"));
    assert!(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.contains("p_decision_at_secs"));
}

#[test]
fn reconcile_validation_enforces_account_id_and_forbids_fresh_commit() {
    use super::super::handover_issue::{
        DirectAxlicCommitAction, DirectAxlicPersistedState, GRACE_BASIS_GRANTED,
        GRACE_BASIS_HOLD_VERIFY_TERM, classify_direct_axlic_commit,
        validate_reconcile_direct_axlic,
    };

    let fresh = DirectAxlicPersistedState {
        handover_id: "hnd_01J00000000000000000000021".to_owned(),
        pod_revoked: true,
        kek_rewrapped: true,
        handover_status: "INITIATED".to_owned(),
        grace_basis_status: GRACE_BASIS_GRANTED.to_owned(),
        direct_axlic_id: None,
        direct_axlic_jcs: None,
        outbox_status: "PENDING".to_owned(),
        outbox_result_jcs: "{}".to_owned(),
    };

    // Reconcile MUST reject fresh writes when direct_axlic_id IS NULL (I42B-B1).
    let fresh_err = validate_reconcile_direct_axlic(
        &fresh,
        "acc_01J00000000000000000000010",
        "acc_01J00000000000000000000010",
        "lic_A",
        "{\"id\":\"A\"}",
    )
    .expect_err("reconcile must forbid CommitFresh when no document is persisted");
    assert!(matches!(
        fresh_err,
        PartnerError::StaleEngagementConflict(ref msg)
            if msg.contains("Проверить срок:") && msg.contains("last_confirmed_step=KEK_REWRAP")
    ));

    // Reconcile MUST reject foreign account_id even when persisted doc exists (I42B-B1).
    let partial = DirectAxlicPersistedState {
        direct_axlic_id: Some("lic_A".to_owned()),
        direct_axlic_jcs: Some("{\"id\":\"A\"}".to_owned()),
        ..fresh.clone()
    };
    let foreign_err = validate_reconcile_direct_axlic(
        &partial,
        "acc_01J00000000000000000000010",
        "acc_01J00000000000000000000020",
        "lic_A",
        "{\"id\":\"A\"}",
    )
    .expect_err("reconcile must reject foreign account_id");
    assert!(matches!(
        foreign_err,
        PartnerError::StaleEngagementConflict(ref msg)
            if msg.contains("Проверить срок:") && msg.contains("last_confirmed_step=KEK_REWRAP")
    ));

    // Reconcile permits RecoverMissingOutboxMark and NoOpAlreadyConfirmed for matching account.
    assert_eq!(
        validate_reconcile_direct_axlic(
            &partial,
            "acc_01J00000000000000000000010",
            "acc_01J00000000000000000000010",
            "lic_A",
            "{\"id\":\"A\"}",
        )
        .unwrap(),
        DirectAxlicCommitAction::RecoverMissingOutboxMark
    );
    let confirmed = DirectAxlicPersistedState {
        handover_status: "COMPLETED".to_owned(),
        outbox_status: "COMPLETED".to_owned(),
        outbox_result_jcs: "{\"id\":\"A\"}".to_owned(),
        ..partial
    };
    assert_eq!(
        validate_reconcile_direct_axlic(
            &confirmed,
            "acc_01J00000000000000000000010",
            "acc_01J00000000000000000000010",
            "lic_A",
            "{\"id\":\"A\"}",
        )
        .unwrap(),
        DirectAxlicCommitAction::NoOpAlreadyConfirmed
    );

    // HOLD_VERIFY_TERM returns 409 StaleEngagementConflict ("Проверить срок").
    let held = DirectAxlicPersistedState {
        grace_basis_status: GRACE_BASIS_HOLD_VERIFY_TERM.to_owned(),
        ..fresh
    };
    let held_err = classify_direct_axlic_commit(&held, "lic_A", "{\"id\":\"A\"}")
        .expect_err("HOLD_VERIFY_TERM must be held");
    assert!(matches!(
        held_err,
        PartnerError::StaleEngagementConflict(ref msg) if msg.contains("Проверить срок:")
    ));
}

#[test]
fn fresh_commit_lease_guard_blocks_unleased_and_unclaimed_workers() {
    use super::super::handover_issue::check_worker_lease_for_fresh_commit;

    // Matching holder succeeds; legacy unleased (None, None) succeeds.
    assert!(
        check_worker_lease_for_fresh_commit(
            "hnd_1",
            Some("worker-alpha"),
            Some("worker-alpha"),
            "KEK_REWRAP",
        )
        .is_ok()
    );
    assert!(check_worker_lease_for_fresh_commit("hnd_1", None, None, "KEK_REWRAP").is_ok());

    // None cannot bypass active lease (I42B-B2).
    assert!(matches!(
        check_worker_lease_for_fresh_commit("hnd_1", None, Some("worker-alpha"), "KEK_REWRAP"),
        Err(PartnerError::StaleEngagementConflict(_))
    ));
    // Different worker cannot bypass active lease.
    assert!(matches!(
        check_worker_lease_for_fresh_commit(
            "hnd_1",
            Some("worker-beta"),
            Some("worker-alpha"),
            "KEK_REWRAP",
        ),
        Err(PartnerError::StaleEngagementConflict(_))
    ));
    // Unclaimed worker cannot commit when no lease exists (I42B-B2).
    assert!(matches!(
        check_worker_lease_for_fresh_commit("hnd_1", Some("worker-unclaimed"), None, "KEK_REWRAP"),
        Err(PartnerError::StaleEngagementConflict(_))
    ));
}
