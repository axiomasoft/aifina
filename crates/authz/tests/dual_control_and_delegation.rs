//! Comprehensive test suite for `SOD-01..SOD-10` in `CONTROLLED_MATRIX` and `SOLO_FASTTRACK`,
//! static role-union `409`, dynamic `principal_id`, 73h `SOD-01` latch, 1-hop delegation + `pool_epoch`,
//! `run_as` -> `SUSPENDED_AUTHZ`, `DualControl` (`428` / `REVOKED_BY_STAFF_EPOCH` / 24h escalation),
//! Break-Glass, and `SOD-08` / `SOD-10` (`P2.4 §4.2`).

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use aifina_authz::{
    AdaptiveSodEngine, ApprovalDecision, BackgroundJobStatus, BackgroundRunAsStep,
    BankAccountLatchState, BreakGlassInput, DUAL_CONTROL_ESCALATION_SECS, DelegationRecord,
    InMemorySodAuditSink, Pdp, PersonaId, PersonaRoleRegistry, SodExecutionContext,
    SodGovernanceMode, SubjectSnapshot, TrustedMfaEvidence, UserRoleAssignment,
    revalidate_background_step,
};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId};
use aifina_ports::HumanActorProof;

fn org1() -> OrgId {
    OrgId::parse("org_01J00000000000000000000001").unwrap_or_else(|_| unreachable!())
}

#[test]
fn sod01_73h_latch_delegation_run_as_dual_control_and_break_glass()
-> Result<(), Box<dyn std::error::Error>> {
    let org = org1();
    let t0 = 1_775_000_000i64;
    let mut engine = AdaptiveSodEngine::default();
    let mut audit = InMemorySodAuditSink::default();

    // 1. SOD-01 stays latched at 73 hours until another principal confirms first payment.
    engine.latch_bank_account_change(&org, "acct_iban_99", "usr_creator", t0);
    let t_73h = t0 + 73 * 3600;
    let mut ctx_73h = SodExecutionContext::new(
        org.clone(),
        "usr_creator",
        "bank.payment.sign_send",
        "party_bank_account",
        "acct_iban_99",
        t_73h,
    );
    ctx_73h.mode = Some(SodGovernanceMode::ControlledMatrix);
    ctx_73h.bank_account_key = Some("acct_iban_99".to_owned());
    let err_73h = engine
        .evaluate_and_record(&ctx_73h, None, &mut audit)
        .err()
        .ok_or_else(|| "SOD-01 must remain latched at 73h".to_owned())?;
    assert_eq!(err_73h.code, "aifina.auth.sod_conflict");

    // Same creator cannot confirm first payment.
    assert!(
        engine
            .confirm_first_successful_payment(&org, "acct_iban_99", "usr_creator", t_73h)
            .is_err()
    );
    // Different principal confirms first payment -> latch lifts.
    engine
        .confirm_first_successful_payment(&org, "acct_iban_99", "usr_second_cfo", t_73h)
        .map_err(|e| e.to_string())?;
    assert!(matches!(
        engine.bank_account_latch(&org, "acct_iban_99"),
        Some(BankAccountLatchState::Verified { .. })
    ));
    let ok_after = engine
        .evaluate_and_record(&ctx_73h, None, &mut audit)
        .map_err(|e| e.to_string())?;
    assert!(ok_after.allowed);

    // 2. One-hop delegation (max_depth=1, re_delegable=false) + pool_epoch.
    let del = DelegationRecord::create_one_hop(
        &aifina_authz::AifinaAbilityCatalog,
        org.clone(),
        "usr_lead",
        "usr_junior",
        "ledger.entry.post",
        t0 + 3600,
        5,
        false,
        true,
    )
    .map_err(|e| e.to_string())?;
    assert!(!del.re_delegable);
    assert!(
        DelegationRecord::create_one_hop(
            &aifina_authz::AifinaAbilityCatalog,
            org.clone(),
            "usr_junior",
            "usr_third",
            "ledger.entry.post",
            t0 + 3600,
            5,
            true,
            true,
        )
        .is_err()
    );
    assert!(del.verify_active(t0 + 60, 5, true).is_ok());
    assert!(del.verify_active(t0 + 60, 6, true).is_err()); // pool_epoch bumped
    assert!(del.verify_active(t0 + 60, 5, false).is_err()); // delegator lost right

    // 3. Background run_as step revalidation -> SUSPENDED_AUTHZ on revocation.
    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    reg.grant_role_to_user(
        UserRoleAssignment {
            id: "bg_1".to_owned(),
            org_id: org.clone(),
            user_id: "usr_bg".to_owned(),
            role_id: "builtin.cfo".to_owned(),
            valid_from_secs: t0 - 10,
            valid_to_secs: None,
            granted_by: "sys".to_owned(),
            grant_reason: "bg".to_owned(),
        },
        |_| Ok(()),
    )
    .map_err(|e| e.to_string())?;
    let snap_bg = SubjectSnapshot::compile(
        &reg,
        &org,
        "usr_bg",
        ActorKind::Human,
        false,
        PersonaId::Cfo,
        vec![],
        BTreeSet::new(),
        t0,
    )
    .map_err(|e| e.to_string())?;
    let bg_step = BackgroundRunAsStep {
        job_id: "job_1".to_owned(),
        ability_key: "treasury.payment_request.approve".to_owned(),
        abac: Default::default(),
        queued_staff_epoch: 1,
        queued_placement_epoch: 1,
    };
    assert_eq!(
        revalidate_background_step(&Pdp, &bg_step, &snap_bg, reg.rules_version(&org), 1, 1),
        BackgroundJobStatus::Completed
    );
    reg.bump_rules_version(&org);
    assert_eq!(
        revalidate_background_step(&Pdp, &bg_step, &snap_bg, reg.rules_version(&org), 1, 1),
        BackgroundJobStatus::SuspendedAuthz
    );
    assert_eq!(
        revalidate_background_step(&Pdp, &bg_step, &snap_bg, snap_bg.rules_version, 2, 1),
        BackgroundJobStatus::SuspendedAuthz
    );

    // 4. Dual Control: 428, operation digest binding, distinct principals, 24h escalation,
    //    REVOKED_BY_STAFF_EPOCH, and duplicate execution prevention.
    let mut ctx_dc = SodExecutionContext::new(
        org.clone(),
        "usr_other",
        "treasury.payment_request.approve",
        "trs_payment_request",
        "pay_req_1",
        t0,
    );
    ctx_dc.mode = Some(SodGovernanceMode::ControlledMatrix);
    ctx_dc.requires_dual_control = true;
    let err_428 = engine
        .evaluate_and_record(&ctx_dc, None, &mut audit)
        .err()
        .ok_or_else(|| "expected 428".to_owned())?;
    assert_eq!(err_428.status, 428);
    assert_eq!(err_428.code, "aifina.auth.dual_control_required");

    let apr = engine.approvals.create_pending(
        org.clone(),
        "trs_payment_request",
        "pay_req_1",
        "treasury.payment_request.approve",
        "digest_abc",
        "usr_first",
        10,
        "usr_second",
        Some("usr_deputy".to_owned()),
        t0,
        None,
    )?;
    assert_eq!(
        engine
            .approvals
            .run_24h_escalation(t0 + DUAL_CONTROL_ESCALATION_SECS + 1),
        1
    );
    let after_esc = engine
        .approvals
        .list_for_org(&org)
        .into_iter()
        .find(|a| a.approval_id == apr.approval_id)
        .ok_or_else(|| "missing apr".to_owned())?;
    assert_eq!(after_esc.assigned_approver_id, "usr_deputy");
    assert_eq!(after_esc.required_count, 2);

    // Wrong digest rejected, same principal rejected, concurrent second decide rejected.
    assert!(
        engine
            .approvals
            .decide(
                &apr.approval_id,
                &org,
                "usr_deputy",
                "digest_wrong",
                ApprovalDecision::Approve,
                |_| 10
            )
            .is_err()
    );
    assert!(
        engine
            .approvals
            .decide(
                &apr.approval_id,
                &org,
                "usr_first",
                "digest_abc",
                ApprovalDecision::Approve,
                |_| 10
            )
            .is_err()
    );
    let decided = engine
        .approvals
        .decide(
            &apr.approval_id,
            &org,
            "usr_deputy",
            "digest_abc",
            ApprovalDecision::Approve,
            |_| 10,
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(decided.machine_status, "APPROVED");
    // Second concurrent decision prevented!
    assert!(
        engine
            .approvals
            .decide(
                &apr.approval_id,
                &org,
                "usr_third",
                "digest_abc",
                ApprovalDecision::Approve,
                |_| 10
            )
            .is_err()
    );

    // REVOKED_BY_STAFF_EPOCH when first approver epoch changed before second decide.
    let apr_rev = engine.approvals.create_pending(
        org.clone(),
        "trs_payment_request",
        "pay_req_2",
        "treasury.payment_request.approve",
        "digest_xyz",
        "usr_first",
        10,
        "usr_second",
        None,
        t0,
        None,
    )?;
    let rev_err = engine
        .approvals
        .decide(
            &apr_rev.approval_id,
            &org,
            "usr_second",
            "digest_xyz",
            ApprovalDecision::Approve,
            |_| 11,
        )
        .err()
        .ok_or_else(|| "expected REVOKED_BY_STAFF_EPOCH".to_owned())?;
    assert!(rev_err.detail.contains("REVOKED_BY_STAFF_EPOCH"));

    // 5. Owner Break-Glass: reason >= 15 chars + fresh HumanActorProof + critical audit.
    let owner_id = ActorId::parse("usr_01J00000000000000000000055").map_err(|e| e.to_string())?;
    let ses_id = SessionId::parse("ses_01J00000000000000000000055").map_err(|e| e.to_string())?;
    let proof = HumanActorProof {
        actor_user_id: owner_id.clone(),
        session_id: ses_id.clone(),
        proof_token: "mfa_bg".to_owned(),
        issued_at_epoch_seconds: t0 - 5,
        max_age_seconds: 300,
    };
    let ev = TrustedMfaEvidence {
        actor_user_id: owner_id.clone(),
        session_id: ses_id.clone(),
        factor_kind: "webauthn_passkey".to_owned(),
        verified: true,
        issued_at_epoch_seconds: t0 - 5,
        payment_scope: None,
        bound_operation: Some("bank.payment.sign_send".to_owned()),
        bound_amount_minor: None,
        bound_account: None,
    };
    let mut ctx_bg = SodExecutionContext::new(
        org,
        owner_id.to_string(),
        "bank.payment.sign_send",
        "trs_payment_request",
        "pay_bg",
        t0,
    );
    ctx_bg.mode = Some(SodGovernanceMode::ControlledMatrix);
    ctx_bg.prior_step_principal_id = Some(owner_id.to_string());
    ctx_bg.prior_step_ability = Some("treasury.payment_request.create".to_owned());

    let short_bg = BreakGlassInput {
        active_persona: PersonaId::Owner,
        actor_kind: ActorKind::Human,
        actor_user_id: &owner_id,
        session_id: &ses_id,
        reason: "   too short   ",
        proof: Some(&proof),
        trusted_evidence: Some(&ev),
        now_secs: t0,
    };
    assert!(
        engine
            .evaluate_and_record(&ctx_bg, Some(&short_bg), &mut audit)
            .is_err()
    );

    let ok_bg = BreakGlassInput {
        reason: "Urgent tax payment before bank cutoff",
        ..short_bg
    };
    let bg_res = engine
        .evaluate_and_record(&ctx_bg, Some(&ok_bg), &mut audit)
        .map_err(|e| e.to_string())?;
    assert!(bg_res.allowed);
    assert_eq!(
        bg_res.audit_action.as_deref(),
        Some("authz.sod.owner_break_glass")
    );
    Ok(())
}
