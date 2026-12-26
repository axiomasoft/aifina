//! Regression tests for C07 / I5: server-side company, role, and direction enforcement
//! across aggregation, row drilldown, read-to-write context drift, pool reuse, and expiry.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use aifina_authz::{
    AbacContext, BasisAccessRequest, BasisDenialReason, ContextRecoveryAction, DecisionEffect, Pdp,
    PersonaId, PersonaRoleRegistry, ScopeCheckStage, SubjectSnapshot, UserRoleAssignment,
    ZeroTtlSnapshotCache, evaluate_basis_access, parse_direction_scope,
};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};

fn org_a() -> Result<OrgId, String> {
    OrgId::parse("org_01J000000000000000000000A1").map_err(|e| e.to_string())
}

fn org_b() -> Result<OrgId, String> {
    OrgId::parse("org_01J000000000000000000000B2").map_err(|e| e.to_string())
}

fn make_ctx(
    org_id: &OrgId,
    actor_raw: &str,
    active_role_id: &str,
    policy_epoch: u64,
    staff_epoch: u64,
    visible_direction_ids: &str,
) -> Result<TenantCtx, String> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse("ten_01J00000000000000000000001").map_err(|e| e.to_string())?,
        org_id: org_id.clone(),
        actor_id: ActorId::parse(actor_raw).map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001")
            .map_err(|e| e.to_string())?,
        active_role_id: active_role_id.to_owned(),
        policy_epoch,
        staff_epoch,
        correlation_id: CommandReceiptId::parse("cmd_01J00000000000000000000001")
            .map_err(|e| e.to_string())?,
        visible_direction_ids: visible_direction_ids.to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    })
}

fn grant(
    reg: &mut PersonaRoleRegistry,
    id: &str,
    org: &OrgId,
    user: &str,
    role_id: &str,
    valid_from_secs: i64,
    valid_to_secs: Option<i64>,
) -> Result<u64, String> {
    reg.grant_role_to_user(
        UserRoleAssignment {
            id: id.to_owned(),
            org_id: org.clone(),
            user_id: user.to_owned(),
            role_id: role_id.to_owned(),
            valid_from_secs,
            valid_to_secs,
            granted_by: "usr_01J00000000000000000000099".to_owned(),
            grant_reason: "c07_i5_test".to_owned(),
        },
        |_| Ok(()),
    )
    .map_err(|e| e.to_string())
}

#[test]
fn i5_owner_summary_scope_before_aggregation_and_row_drilldown_denial() -> Result<(), String> {
    let org_a = org_a()?;
    let org_b = org_b()?;
    let now = 1_776_000_000i64;
    let owner_id = "usr_01J00000000000000000000101";
    let chief_id = "usr_01J00000000000000000000102";

    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    grant(
        &mut reg,
        "asn_owner_a",
        &org_a,
        owner_id,
        "builtin.owner",
        now - 60,
        None,
    )?;
    grant(
        &mut reg,
        "asn_chief_a",
        &org_a,
        chief_id,
        "builtin.chief_accountant",
        now - 60,
        None,
    )?;
    reg.activate_persona(&org_a, owner_id, PersonaId::Owner, now)
        .map_err(|e| e.to_string())?;

    let rv_a = reg.rules_version(&org_a);
    let owner_snap = SubjectSnapshot::compile(
        &reg,
        &org_a,
        owner_id,
        ActorKind::Human,
        false,
        PersonaId::Owner,
        vec!["dir_a".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let owner_ctx = make_ctx(&org_a, owner_id, "owner", rv_a, 1, "dir_a")?;

    // 1. Owner opens summary in A for allowed direction -> allowed before aggregation.
    let summary_ok = Pdp.evaluate_for_context(
        &reg,
        &owner_ctx,
        &owner_snap,
        ScopeCheckStage::BeforeAggregation,
        "report.mgmt.read",
        &AbacContext {
            resource_direction_id: Some("dir_a".to_owned()),
            ..Default::default()
        },
        now,
    );
    assert_eq!(summary_ok.effect, DecisionEffect::Allow);
    assert_eq!(summary_ok.recovery, ContextRecoveryAction::Proceed);

    // 2. Owner summary in forbidden direction -> denied (not only WarehouseMarketplace!).
    let summary_forbidden = Pdp.evaluate_for_context(
        &reg,
        &owner_ctx,
        &owner_snap,
        ScopeCheckStage::BeforeAggregation,
        "report.mgmt.read",
        &AbacContext {
            resource_direction_id: Some("dir_forbidden".to_owned()),
            ..Default::default()
        },
        now,
    );
    assert_eq!(summary_forbidden.effect, DecisionEffect::Deny);
    assert_eq!(
        summary_forbidden.reason_code,
        "aifina.auth.permission_denied"
    );
    assert!(summary_forbidden.keep_previous_profile);

    // Direct Pdp::evaluate also enforces direction_scope for Owner (compatibility parity).
    let legacy_forbidden = Pdp.evaluate(
        &owner_snap,
        rv_a,
        "report.mgmt.read",
        &AbacContext {
            resource_direction_id: Some("dir_forbidden".to_owned()),
            ..Default::default()
        },
    );
    assert_eq!(legacy_forbidden.effect, DecisionEffect::Deny);
    assert_eq!(
        legacy_forbidden.reason_code,
        "aifina.auth.permission_denied"
    );

    // 3. Unknown/empty direction scope stops query and returns to org selection,
    //    leaving the previously confirmed profile intact.
    for bad_scope in ["", "   ", "dir_a,"] {
        assert!(parse_direction_scope(bad_scope).is_err());
        let bad_ctx = make_ctx(&org_a, owner_id, "owner", rv_a, 1, bad_scope)?;
        let unknown = Pdp.evaluate_for_context(
            &reg,
            &bad_ctx,
            &owner_snap,
            ScopeCheckStage::BeforeAggregation,
            "report.mgmt.read",
            &AbacContext::default(),
            now,
        );
        assert_eq!(unknown.effect, DecisionEffect::Deny);
        assert_eq!(unknown.reason_code, "aifina.auth.direction_scope_unknown");
        assert_eq!(
            unknown.recovery,
            ContextRecoveryAction::ReturnToOrgSelection
        );
        assert!(unknown.keep_previous_profile);
    }
    // Attempt to switch to unassigned role in org_b fails and preserves confirmed profile in org_a.
    assert!(
        reg.activate_persona(&org_b, owner_id, PersonaId::ChiefAccountant, now)
            .is_err()
    );
    assert_eq!(
        reg.last_active_persona(&org_a, owner_id, now),
        Some(PersonaId::Owner)
    );

    // 4. Right to summary does NOT open primary document (neither in allowed nor forbidden direction).
    for target_dir in ["dir_a", "dir_forbidden"] {
        let drilldown = Pdp.evaluate_for_context(
            &reg,
            &owner_ctx,
            &owner_snap,
            ScopeCheckStage::RowDrilldown,
            "doc.primary.read",
            &AbacContext {
                resource_direction_id: Some(target_dir.to_owned()),
                resource_id: Some("doc_01J00000000000000000000055".to_owned()),
                ..Default::default()
            },
            now,
        );
        assert_eq!(drilldown.effect, DecisionEffect::Deny);
        assert_eq!(drilldown.reason_code, "aifina.auth.permission_denied");

        let basis = evaluate_basis_access(
            &owner_snap,
            rv_a,
            &BasisAccessRequest {
                target_org_id: org_a.clone(),
                target_direction_id: Some(target_dir.to_owned()),
                document_id: "doc_01J00000000000000000000055".to_owned(),
                summary_amount_available: true,
            },
        );
        assert!(!basis.allowed);
        assert_eq!(basis.reason, Some(BasisDenialReason::MissingPrimaryRead));
    }

    // 5. Even ChiefAccountant (who holds doc.primary.read) cannot open primary in forbidden direction.
    let chief_snap = SubjectSnapshot::compile(
        &reg,
        &org_a,
        chief_id,
        ActorKind::Human,
        false,
        PersonaId::ChiefAccountant,
        vec!["dir_a".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let chief_ctx = make_ctx(&org_a, chief_id, "chief_accountant", rv_a, 1, "dir_a")?;

    let chief_drill_ok = Pdp.evaluate_for_context(
        &reg,
        &chief_ctx,
        &chief_snap,
        ScopeCheckStage::RowDrilldown,
        "doc.primary.read",
        &AbacContext {
            resource_direction_id: Some("dir_a".to_owned()),
            resource_id: Some("doc_01J00000000000000000000056".to_owned()),
            ..Default::default()
        },
        now,
    );
    assert_eq!(chief_drill_ok.effect, DecisionEffect::Allow);

    let chief_drill_forbidden = Pdp.evaluate_for_context(
        &reg,
        &chief_ctx,
        &chief_snap,
        ScopeCheckStage::RowDrilldown,
        "doc.primary.read",
        &AbacContext {
            resource_direction_id: Some("dir_forbidden".to_owned()),
            resource_id: Some("doc_01J00000000000000000000057".to_owned()),
            ..Default::default()
        },
        now,
    );
    assert_eq!(chief_drill_forbidden.effect, DecisionEffect::Deny);
    assert_eq!(
        chief_drill_forbidden.reason_code,
        "aifina.auth.permission_denied"
    );

    let basis_forbidden = evaluate_basis_access(
        &chief_snap,
        rv_a,
        &BasisAccessRequest {
            target_org_id: org_a,
            target_direction_id: Some("dir_forbidden".to_owned()),
            document_id: "doc_01J00000000000000000000057".to_owned(),
            summary_amount_available: true,
        },
    );
    assert!(!basis_forbidden.allowed);
    assert_eq!(
        basis_forbidden.reason,
        Some(BasisDenialReason::DirectionHidden)
    );
    Ok(())
}

#[test]
fn i5_read_to_write_context_drift_pool_reuse_and_expiry_recovery() -> Result<(), String> {
    let org_a = org_a()?;
    let org_b = org_b()?;
    let now = 1_776_000_000i64;
    let expiry = now + 300;
    let chief_id = "usr_01J00000000000000000000201";

    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    grant(
        &mut reg,
        "asn_chief_a_timed",
        &org_a,
        chief_id,
        "builtin.chief_accountant",
        now - 60,
        Some(expiry),
    )?;
    grant(
        &mut reg,
        "asn_chief_b",
        &org_b,
        chief_id,
        "builtin.chief_accountant",
        now - 60,
        None,
    )?;

    let mut pool = ZeroTtlSnapshotCache::default();
    let scope_a = vec!["dir_a".to_owned()];
    let scope_b = vec!["dir_b".to_owned()];
    let grants = BTreeSet::new();

    let rv_a = reg.rules_version(&org_a);
    let rv_b = reg.rules_version(&org_b);
    assert_eq!(
        rv_a, rv_b,
        "same numeric version across orgs must not bypass org check"
    );

    let snap_a = pool
        .get_or_refresh(
            &reg,
            &org_a,
            chief_id,
            ActorKind::Human,
            false,
            PersonaId::ChiefAccountant,
            &scope_a,
            &grants,
            now,
        )
        .map_err(|e| e.to_string())?
        .clone();
    let ctx_a = make_ctx(&org_a, chief_id, "chief_accountant", rv_a, 9, "dir_a")?;

    // 1. ChiefAccountant prepares write in Org A, allowed direction dir_a -> allowed.
    let bound_cmd = Pdp
        .prepare_bound_command(
            &reg,
            &ctx_a,
            &snap_a,
            "doc.primary.post",
            AbacContext {
                resource_direction_id: Some("dir_a".to_owned()),
                resource_amount_minor: Some(250_000),
                ..Default::default()
            },
            now,
        )
        .map_err(|d| format!("expected prepare allow, got {}", d.reason_code))?;

    // Posting in forbidden direction dir_b under Org A fails at prepare.
    let bad_dir_prepare = Pdp.prepare_bound_command(
        &reg,
        &ctx_a,
        &snap_a,
        "doc.primary.post",
        AbacContext {
            resource_direction_id: Some("dir_b".to_owned()),
            resource_amount_minor: Some(250_000),
            ..Default::default()
        },
        now,
    );
    assert!(bad_dir_prepare.is_err());

    // Normal commit in matching context succeeds.
    let commit_ok = Pdp.verify_bound_command_at_commit(&reg, &bound_cmd, &ctx_a, &snap_a, now);
    assert_eq!(commit_ok.effect, DecisionEffect::Allow);

    // 2. Mutate one context field at a time between read/prepare and commit:
    // (a) Organization changes A -> B (even with identical numeric rules_version!).
    let snap_b = pool
        .get_or_refresh(
            &reg,
            &org_b,
            chief_id,
            ActorKind::Human,
            false,
            PersonaId::ChiefAccountant,
            &scope_b,
            &grants,
            now,
        )
        .map_err(|e| e.to_string())?
        .clone();
    let ctx_b = make_ctx(&org_b, chief_id, "chief_accountant", rv_b, 9, "dir_b")?;
    let drift_org = Pdp.verify_bound_command_at_commit(&reg, &bound_cmd, &ctx_b, &snap_b, now);
    assert_eq!(drift_org.effect, DecisionEffect::Deny);
    assert_eq!(drift_org.reason_code, "aifina.auth.org_mismatch");
    assert_eq!(
        drift_org.recovery,
        ContextRecoveryAction::ReturnToOrgSelection
    );

    // (b) Role changes chief_accountant -> owner.
    let ctx_role_drift = make_ctx(&org_a, chief_id, "owner", rv_a, 9, "dir_a")?;
    let drift_role =
        Pdp.verify_bound_command_at_commit(&reg, &bound_cmd, &ctx_role_drift, &snap_a, now);
    assert_eq!(drift_role.effect, DecisionEffect::Deny);
    assert_eq!(drift_role.reason_code, "aifina.auth.context_mismatch");
    assert_eq!(
        drift_role.recovery,
        ContextRecoveryAction::CancelWriteAndReRead
    );

    // (c) Staff epoch bumps 9 -> 10.
    let ctx_staff_drift = make_ctx(&org_a, chief_id, "chief_accountant", rv_a, 10, "dir_a")?;
    let drift_staff =
        Pdp.verify_bound_command_at_commit(&reg, &bound_cmd, &ctx_staff_drift, &snap_a, now);
    assert_eq!(drift_staff.effect, DecisionEffect::Deny);
    assert_eq!(drift_staff.reason_code, "aifina.auth.staff_epoch_stale");
    assert_eq!(
        drift_staff.recovery,
        ContextRecoveryAction::CancelWriteAndReRead
    );

    // (d) Direction scope narrows so dir_a is no longer visible.
    let snap_a_narrow = SubjectSnapshot::compile(
        &reg,
        &org_a,
        chief_id,
        ActorKind::Human,
        false,
        PersonaId::ChiefAccountant,
        vec!["dir_other".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let ctx_dir_drift = make_ctx(&org_a, chief_id, "chief_accountant", rv_a, 9, "dir_other")?;
    let drift_dir =
        Pdp.verify_bound_command_at_commit(&reg, &bound_cmd, &ctx_dir_drift, &snap_a_narrow, now);
    assert_eq!(drift_dir.effect, DecisionEffect::Deny);
    assert_eq!(drift_dir.reason_code, "aifina.auth.permission_denied");

    // 3. Cancel/timeout request in A and serve B through the same snapshot pool:
    //    verify no leftover Org A parameters leak into Org B.
    assert_eq!(snap_b.org_id, org_b);
    assert_eq!(snap_b.direction_scope, vec!["dir_b".to_owned()]);
    let cross_dir_in_b = Pdp.evaluate_for_context(
        &reg,
        &ctx_b,
        &snap_b,
        ScopeCheckStage::WriteCommit,
        "doc.primary.post",
        &AbacContext {
            resource_direction_id: Some("dir_a".to_owned()),
            resource_amount_minor: Some(100_000),
            ..Default::default()
        },
        now,
    );
    assert_eq!(cross_dir_in_b.effect, DecisionEffect::Deny);
    assert_eq!(cross_dir_in_b.reason_code, "aifina.auth.permission_denied");

    let valid_in_b = Pdp.evaluate_for_context(
        &reg,
        &ctx_b,
        &snap_b,
        ScopeCheckStage::WriteCommit,
        "doc.primary.post",
        &AbacContext {
            resource_direction_id: Some("dir_b".to_owned()),
            resource_amount_minor: Some(100_000),
            ..Default::default()
        },
        now,
    );
    assert_eq!(valid_in_b.effect, DecisionEffect::Allow);

    // 4. Authority expires between prepare and commit (NO rules_version bump!):
    //    cancel write, re-grant, re-read in new context, and succeed on retry.
    assert_eq!(reg.rules_version(&org_a), rv_a);
    let expired_commit =
        Pdp.verify_bound_command_at_commit(&reg, &bound_cmd, &ctx_a, &snap_a, expiry);
    assert_eq!(expired_commit.effect, DecisionEffect::Deny);
    assert_eq!(expired_commit.reason_code, "aifina.auth.assignment_expired");
    assert_eq!(
        expired_commit.recovery,
        ContextRecoveryAction::CancelWriteAndReRead
    );
    // Warm pool also refuses to serve expired Org A snapshot.
    assert!(
        pool.get_or_refresh(
            &reg,
            &org_a,
            chief_id,
            ActorKind::Human,
            false,
            PersonaId::ChiefAccountant,
            &scope_a,
            &grants,
            expiry,
        )
        .is_err()
    );

    // Renew assignment -> rules_version bumps; stale bound_cmd still fails with policy_epoch_stale.
    let rv_a_new = grant(
        &mut reg,
        "asn_chief_a_renewed",
        &org_a,
        chief_id,
        "builtin.chief_accountant",
        expiry,
        None,
    )?;
    assert!(rv_a_new > rv_a);

    let fresh_snap_a = pool
        .get_or_refresh(
            &reg,
            &org_a,
            chief_id,
            ActorKind::Human,
            false,
            PersonaId::ChiefAccountant,
            &scope_a,
            &grants,
            expiry + 1,
        )
        .map_err(|e| e.to_string())?
        .clone();
    let fresh_ctx_a = make_ctx(&org_a, chief_id, "chief_accountant", rv_a_new, 9, "dir_a")?;

    let stale_after_renew = Pdp.verify_bound_command_at_commit(
        &reg,
        &bound_cmd,
        &fresh_ctx_a,
        &fresh_snap_a,
        expiry + 1,
    );
    assert_eq!(stale_after_renew.effect, DecisionEffect::Deny);
    assert_eq!(
        stale_after_renew.reason_code,
        "aifina.auth.policy_epoch_stale"
    );

    // Re-read & re-prepare in the renewed context -> commit succeeds!
    let retried_cmd = Pdp
        .prepare_bound_command(
            &reg,
            &fresh_ctx_a,
            &fresh_snap_a,
            "doc.primary.post",
            AbacContext {
                resource_direction_id: Some("dir_a".to_owned()),
                resource_amount_minor: Some(250_000),
                ..Default::default()
            },
            expiry + 1,
        )
        .map_err(|d| format!("expected renewed prepare allow, got {}", d.reason_code))?;
    let retry_commit = Pdp.verify_bound_command_at_commit(
        &reg,
        &retried_cmd,
        &fresh_ctx_a,
        &fresh_snap_a,
        expiry + 1,
    );
    assert_eq!(retry_commit.effect, DecisionEffect::Allow);
    assert_eq!(retry_commit.recovery, ContextRecoveryAction::Proceed);
    Ok(())
}

#[test]
fn i5_restricted_scope_write_and_drilldown_require_target_direction_and_actor_kind_match()
-> Result<(), String> {
    let org_a = org_a()?;
    let now = 1_776_000_000i64;
    let chief_id = "usr_01J00000000000000000000301";

    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    grant(
        &mut reg,
        "asn_chief_a_strict",
        &org_a,
        chief_id,
        "builtin.chief_accountant",
        now - 60,
        None,
    )?;
    let rv_a = reg.rules_version(&org_a);
    let snap = SubjectSnapshot::compile(
        &reg,
        &org_a,
        chief_id,
        ActorKind::Human,
        false,
        PersonaId::ChiefAccountant,
        vec!["dir_a".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let ctx = make_ctx(&org_a, chief_id, "chief_accountant", rv_a, 1, "dir_a")?;

    // Restricted scope without target direction fails closed on RowDrilldown and WriteCommit.
    let drill_missing = Pdp.evaluate_for_context(
        &reg,
        &ctx,
        &snap,
        ScopeCheckStage::RowDrilldown,
        "doc.primary.read",
        &AbacContext::default(),
        now,
    );
    assert_eq!(drill_missing.effect, DecisionEffect::Deny);
    assert_eq!(
        drill_missing.reason_code,
        "aifina.auth.direction_scope_unknown"
    );
    assert_eq!(
        drill_missing.recovery,
        ContextRecoveryAction::ReturnToOrgSelection
    );

    let write_missing = Pdp.prepare_bound_command(
        &reg,
        &ctx,
        &snap,
        "doc.primary.post",
        AbacContext {
            resource_direction_id: None,
            resource_amount_minor: Some(100_000),
            ..Default::default()
        },
        now,
    );
    let write_err = write_missing
        .err()
        .ok_or_else(|| "expected write commit without target direction to fail".to_owned())?;
    assert_eq!(write_err.reason_code, "aifina.auth.direction_scope_unknown");
    assert_eq!(
        write_err.recovery,
        ContextRecoveryAction::ReturnToOrgSelection
    );
    assert!(write_err.keep_previous_profile);

    // Mismatched actor_kind between live TenantCtx and Human snapshot fails closed.
    let mut ai_ctx = ctx;
    ai_ctx.actor_kind = ActorKind::Ai;
    let actor_kind_drift = Pdp.evaluate_for_context(
        &reg,
        &ai_ctx,
        &snap,
        ScopeCheckStage::BeforeAggregation,
        "report.mgmt.read",
        &AbacContext {
            resource_direction_id: Some("dir_a".to_owned()),
            ..Default::default()
        },
        now,
    );
    assert_eq!(actor_kind_drift.effect, DecisionEffect::Deny);
    assert_eq!(actor_kind_drift.reason_code, "aifina.auth.context_mismatch");
    assert_eq!(
        actor_kind_drift.recovery,
        ContextRecoveryAction::CancelWriteAndReRead
    );
    Ok(())
}

#[test]
fn i5_rollback_adapter_parity_between_legacy_pdp_and_context_bound_branch() -> Result<(), String> {
    let org_a = org_a()?;
    let now = 1_776_000_000i64;
    let owner_id = "usr_01J00000000000000000000401";
    let chief_id = "usr_01J00000000000000000000402";

    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    grant(
        &mut reg,
        "asn_owner_parity",
        &org_a,
        owner_id,
        "builtin.owner",
        now - 60,
        None,
    )?;
    grant(
        &mut reg,
        "asn_chief_parity",
        &org_a,
        chief_id,
        "builtin.chief_accountant",
        now - 60,
        None,
    )?;
    let rv_a = reg.rules_version(&org_a);

    let owner_snap = SubjectSnapshot::compile(
        &reg,
        &org_a,
        owner_id,
        ActorKind::Human,
        false,
        PersonaId::Owner,
        vec!["dir_a".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let owner_ctx = make_ctx(&org_a, owner_id, "owner", rv_a, 1, "dir_a")?;

    let chief_snap = SubjectSnapshot::compile(
        &reg,
        &org_a,
        chief_id,
        ActorKind::Human,
        false,
        PersonaId::ChiefAccountant,
        vec!["dir_a".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let chief_ctx = make_ctx(&org_a, chief_id, "chief_accountant", rv_a, 1, "dir_a")?;

    // Compare legacy Pdp::evaluate vs new Pdp::evaluate_for_context on identical inputs.
    let cases = [
        (
            &owner_ctx,
            &owner_snap,
            ScopeCheckStage::BeforeAggregation,
            "report.mgmt.read",
            "dir_a",
            DecisionEffect::Allow,
        ),
        (
            &owner_ctx,
            &owner_snap,
            ScopeCheckStage::BeforeAggregation,
            "report.mgmt.read",
            "dir_forbidden",
            DecisionEffect::Deny,
        ),
        (
            &owner_ctx,
            &owner_snap,
            ScopeCheckStage::RowDrilldown,
            "doc.primary.read",
            "dir_a",
            DecisionEffect::Deny,
        ),
        (
            &chief_ctx,
            &chief_snap,
            ScopeCheckStage::RowDrilldown,
            "doc.primary.read",
            "dir_a",
            DecisionEffect::Allow,
        ),
        (
            &chief_ctx,
            &chief_snap,
            ScopeCheckStage::RowDrilldown,
            "doc.primary.read",
            "dir_forbidden",
            DecisionEffect::Deny,
        ),
    ];

    for (ctx, snap, stage, ability, dir, expected_effect) in cases {
        let abac = AbacContext {
            resource_direction_id: Some(dir.to_owned()),
            ..Default::default()
        };
        let legacy = Pdp.evaluate(snap, rv_a, ability, &abac);
        let bound = Pdp.evaluate_for_context(&reg, ctx, snap, stage, ability, &abac, now);
        assert_eq!(legacy.effect, expected_effect);
        assert_eq!(bound.effect, legacy.effect);
        assert_eq!(bound.reason_code, legacy.reason_code);
    }

    // Compare legacy verify_prepared_at_commit vs verify_bound_command_at_commit on same command.
    let bound_cmd = Pdp
        .prepare_bound_command(
            &reg,
            &chief_ctx,
            &chief_snap,
            "doc.primary.post",
            AbacContext {
                resource_direction_id: Some("dir_a".to_owned()),
                resource_amount_minor: Some(50_000),
                ..Default::default()
            },
            now,
        )
        .map_err(|d| format!("expected prepare allow, got {}", d.reason_code))?;

    let legacy_ok = Pdp.verify_prepared_at_commit(&bound_cmd.prepared, &chief_snap, rv_a);
    let bound_ok =
        Pdp.verify_bound_command_at_commit(&reg, &bound_cmd, &chief_ctx, &chief_snap, now);
    assert_eq!(legacy_ok.effect, DecisionEffect::Allow);
    assert_eq!(bound_ok.effect, legacy_ok.effect);

    // After policy epoch bump, both legacy and bound commit fail with policy_epoch_stale.
    let rv_bumped = reg.revoke_user_role(&org_a, owner_id, "builtin.owner");
    let mut bumped_ctx = chief_ctx;
    bumped_ctx.policy_epoch = rv_bumped;
    let fresh_chief_snap = SubjectSnapshot::compile(
        &reg,
        &org_a,
        chief_id,
        ActorKind::Human,
        false,
        PersonaId::ChiefAccountant,
        vec!["dir_a".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let legacy_stale =
        Pdp.verify_prepared_at_commit(&bound_cmd.prepared, &fresh_chief_snap, rv_bumped);
    let bound_stale =
        Pdp.verify_bound_command_at_commit(&reg, &bound_cmd, &bumped_ctx, &fresh_chief_snap, now);
    assert_eq!(legacy_stale.effect, DecisionEffect::Deny);
    assert_eq!(legacy_stale.reason_code, "aifina.auth.policy_epoch_stale");
    assert_eq!(bound_stale.effect, legacy_stale.effect);
    assert_eq!(bound_stale.reason_code, legacy_stale.reason_code);
    Ok(())
}
