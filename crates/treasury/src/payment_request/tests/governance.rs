use super::*;
use crate::treasury_commands::{BatchBuildPaymentOrdersCommand, BatchCandidate, TreasuryCommand};
use aifina_authz::{
    PersonaId, PersonaRoleRegistry, SubjectSnapshot, TrustedMfaEvidence, UserRoleAssignment,
    adaptive_sod::{
        ApprovalDecision, ApprovalStatus,
        SodGovernanceMode::{ControlledMatrix, SoloFasttrack},
    },
};
use aifina_core::{ActorKind, SessionId};
use aifina_ports::HumanActorProof;

const CONFLICT: &str = "aifina.auth.sod_conflict";
const DUAL: &str = "aifina.auth.dual_control_required";

fn conflict(c: &mut Case, rule: &str) -> Test {
    let e = denied(c.approve(None), CONFLICT)?;
    assert_eq!(e.status, 403);
    assert_eq!(e.violations[0].code, rule);
    c.check(Draft, 0, &[])
}

#[test]
fn role_switch_and_delegation_do_not_change_the_maker() -> Test {
    let mut roles = PersonaRoleRegistry::with_seeded_builtins();
    let maker = actor(1);
    let mut c = Case::new(1, 1250, 1300, BlockingEscalate)?;
    for (n, persona) in [(1, PersonaId::Cfo), (2, PersonaId::Owner)] {
        roles.grant_role_to_user(
            UserRoleAssignment {
                id: key("asn", n)?.to_string(),
                org_id: org(),
                user_id: maker.to_string(),
                role_id: persona.builtin_role_key().into(),
                valid_from_secs: 1,
                valid_to_secs: None,
                granted_by: actor(9).to_string(),
                grant_reason: "Treasury oversight".into(),
            },
            |abilities| {
                AdaptiveSodEngine::check_static_role_union(SoloFasttrack, abilities).map(|_| ())
            },
        )?;
        roles.activate_persona(&org(), maker.as_str(), persona, 100)?;
        let subject = SubjectSnapshot::compile(
            &roles,
            &org(),
            maker.as_str(),
            ActorKind::Human,
            false,
            persona,
            vec!["*".into()],
            Default::default(),
            100,
        )?;
        c.ctx.principal_id = subject.user_id;
        conflict(&mut c, "SOD-02")?;
    }
    c.ctx.principal_id = actor(2).to_string();
    c.ctx.delegated_from_principals.insert(maker.to_string());
    conflict(&mut c, "SOD-02")?;
    c.ctx.delegated_from_principals.clear();
    c.ctx.prior_step_principal_id = Some(actor(2).to_string());
    c.ctx.three_way_match_limit_minor = Some(1249);
    for ability in ["inventory.movement.post", "doc.primary.post_incoming"] {
        c.ctx.prior_step_ability = Some(ability.into());
        conflict(&mut c, "SOD-06")?;
    }
    c.ctx.three_way_match_limit_minor = Some(1250);
    assert_eq!(c.approve(None)?, Reservation::WithinLimit);
    c.check(ApprovedInCalendar, 1250, &[])
}

#[test]
fn unverified_edit_still_requires_independent_confirmation_at_and_after_72_hours() -> Test {
    let mut c = Case::new(1, 1250, 1300, BlockingEscalate)?;
    let account = "12345678901234567890";
    c.engine
        .latch_bank_account_change(&org(), account, actor(2).as_str(), 100);
    // The live first-payment latch has no time-only release.
    for elapsed in [259_199, 259_200, 259_201] {
        c.ctx.now_secs = 100 + elapsed;
        conflict(&mut c, "SOD-01")?;
        denied(
            c.engine.confirm_first_successful_payment(
                &org(),
                account,
                actor(2).as_str(),
                c.ctx.now_secs,
            ),
            CONFLICT,
        )?;
    }
    c.engine
        .confirm_first_successful_payment(&org(), account, actor(3).as_str(), 259_302)?;
    c.ctx.now_secs = 259_303;
    assert_eq!(c.approve(None)?, Reservation::WithinLimit);
    c.check(ApprovedInCalendar, 1250, &[])
}

#[test]
fn deputy_assignment_after_24_hours_does_not_replace_second_decision() -> Test {
    let mut c = Case::new(1, 1250, 1300, BlockingEscalate)?;
    c.ctx.requires_dual_control = true;
    assert_eq!(denied(c.approve(None), DUAL)?.status, 428);
    c.check(Draft, 0, &[])?;
    let digest = jcs_sha256_hex(&draft(1, 1250)?)?;
    let pending = c.engine.approvals.create_pending(
        org(),
        "trs_payment_request",
        PaymentId::from_parts(1, 0, 1).to_string(),
        "treasury.payment_request.approve",
        &digest,
        actor(2).to_string(),
        1,
        actor(3).to_string(),
        Some(actor(4).to_string()),
        100,
        None,
    )?;
    assert_eq!(pending.required_count, 2);
    let id = pending.approval_id;
    for (now, count, assigned, escalated) in [
        (86499, 0, 3, None),
        (86500, 0, 3, None),
        (86501, 1, 4, Some(86501)),
        (86502, 0, 4, Some(86501)),
    ] {
        assert_eq!(c.engine.approvals.run_24h_escalation(now), count);
        let rows = c.engine.approvals.list_for_org(&org());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].assigned_approver_id, actor(assigned).as_str());
        assert_eq!(rows[0].escalated_at_secs, escalated);
        assert_eq!(rows[0].status, ApprovalStatus::PendingSecondApproval);
        assert_eq!(rows[0].second_approver_id, None);
    }
    c.ctx.now_secs = 86503;
    c.ctx.completed_approval_id = Some(id.clone());
    denied(c.approve(None), DUAL)?;
    c.check(Draft, 0, &[])?;
    let mut decide = |who, digest: &str| {
        c.engine.approvals.decide(
            &id,
            &org(),
            actor(who).as_str(),
            digest,
            ApprovalDecision::Approve,
            |_| 1,
        )
    };
    denied(decide(2, &digest), CONFLICT)?;
    denied(
        decide(4, &jcs_sha256_hex(&draft(1, 1251)?)?),
        "aifina.conflict.revision_mismatch",
    )?;
    let result = decide(4, &digest)?;
    assert_eq!(result.approval.status, ApprovalStatus::Approved);
    assert_eq!(
        result.approval.second_approver_id,
        Some(actor(4).to_string())
    );
    c.ctx.principal_id = actor(4).to_string();
    assert_eq!(c.approve(None)?, Reservation::WithinLimit);
    c.check(ApprovedInCalendar, 1250, &[])?;
    assert_eq!(
        c.engine.approvals.list_for_org(&org())[0].status,
        ApprovalStatus::Consumed
    );
    denied(
        c.engine.approvals.verify_and_consume(
            &id,
            &org(),
            "treasury.payment_request.approve",
            PaymentId::from_parts(1, 0, 1).as_str(),
            &digest,
            |_| 1,
        ),
        "aifina.conflict.revision_mismatch",
    )?;
    Ok(())
}

#[test]
fn solo_self_approval_records_advisory_and_only_the_calendar_commitment() -> Test {
    let mut c = Case::new(1, 1250, 1300, BlockingEscalate)?;
    c.ctx.mode = Some(SoloFasttrack);
    c.ctx.requires_dual_control = true;
    c.ctx.principal_id = actor(1).to_string();
    let cmd = TreasuryCommand::Approve {
        id: PaymentId::from_parts(1, 0, 1),
    }
    .envelope(&key("cmd", 1)?)?;
    assert_eq!(cmd.command_key, "treasury.payment_request.approve");
    assert_eq!(
        cmd.payload,
        serde_json::json!({"operation":"approve","id":PaymentId::from_parts(1,0,1)})
    );
    assert_eq!(c.approve(None)?, Reservation::WithinLimit);
    c.check(ApprovedInCalendar, 1250, &[])?;
    assert_eq!(c.audit.entries.len(), 1);
    let event = &c.audit.entries[0];
    assert_eq!(event.action, "authz.sod.advisory_bypass");
    assert_eq!(event.severity, "advisory");
    assert_eq!(event.rule_code, "SOD-02");
    assert_eq!(event.principal_id, actor(1).as_str());
    Ok(())
}

#[test]
fn owner_override_requires_bound_human_proof_and_critical_audit() -> Test {
    let mut c = Case::new(1, 1250, 1300, BlockingEscalate)?;
    c.ctx.requires_dual_control = true;
    let owner = actor(2);
    let session = SessionId::from_parts(1, 0, 1);
    let proof = HumanActorProof {
        actor_user_id: actor(2),
        session_id: SessionId::from_parts(1, 0, 1),
        proof_token: "confirmation".into(),
        issued_at_epoch_seconds: 95,
        max_age_seconds: 300,
    };
    let mut evidence = TrustedMfaEvidence {
        actor_user_id: actor(2),
        session_id: SessionId::from_parts(1, 0, 1),
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        issued_at_epoch_seconds: 95,
        payment_scope: Some((org(), PaymentId::from_parts(1, 0, 1))),
        bound_operation: Some("treasury.payment_request.approve".into()),
        bound_amount_minor: Some(1251),
        bound_account: Some("12345678901234567890".into()),
    };
    let mut bg = BreakGlassInput {
        active_persona: PersonaId::Owner,
        actor_kind: ActorKind::Human,
        actor_user_id: &owner,
        session_id: &session,
        reason: "Emergency supplier payment",
        proof: None,
        trusted_evidence: None,
        now_secs: 100,
    };
    denied(c.approve(Some(&bg)), "aifina.auth.ai_execution_forbidden")?;
    bg.proof = Some(&proof);
    denied(
        c.approve(Some(&BreakGlassInput {
            trusted_evidence: Some(&evidence),
            ..bg
        })),
        "aifina.auth.ai_execution_forbidden",
    )?;
    evidence.bound_amount_minor = Some(1250);
    bg.trusted_evidence = Some(&evidence);
    denied(
        c.approve(Some(&BreakGlassInput {
            active_persona: PersonaId::Cfo,
            ..bg
        })),
        CONFLICT,
    )?;
    denied(
        c.approve(Some(&BreakGlassInput {
            reason: "urgent",
            ..bg
        })),
        INVALID,
    )?;
    assert!(c.audit.entries.is_empty());
    c.check(Draft, 0, &[])?;
    assert_eq!(c.approve(Some(&bg))?, Reservation::WithinLimit);
    c.check(ApprovedInCalendar, 1250, &[])?;
    assert_eq!(c.audit.entries.len(), 1);
    let event = &c.audit.entries[0];
    assert_eq!(event.action, "authz.sod.owner_break_glass");
    assert_eq!(event.severity, "critical");
    assert_eq!(event.rule_code, "SOD-02");
    assert_eq!(event.reason, "Emergency supplier payment");
    assert_eq!(event.principal_id, actor(2).as_str());
    assert_eq!(event.object_id, PaymentId::from_parts(1, 0, 1).as_str());
    assert_eq!(event.org_id, org());
    Ok(())
}

#[test]
fn cross_inn_batch_is_refused_even_for_individually_approved_requests() -> Test {
    let mut a = Case::new(1, 1250, 1300, BlockingEscalate)?;
    let mut b = Case::new(2, 450, 500, BlockingEscalate)?;
    assert_eq!(a.approve(None)?, Reservation::WithinLimit);
    assert_eq!(b.approve(None)?, Reservation::WithinLimit);
    let batch = BatchBuildPaymentOrdersCommand {
        request_ids: vec![
            PaymentId::from_parts(1, 0, 1),
            PaymentId::from_parts(1, 0, 2),
        ],
    };
    let candidate = |request, payer_inn| BatchCandidate {
        request,
        payer_inn,
        bec_quarantine_hold: false,
        payroll_preparer: None,
    };
    a.ctx.ability_key = "treasury.batch_build_payment_orders".into();
    for mode in [ControlledMatrix, SoloFasttrack] {
        a.ctx.mode = Some(mode);
        denied(
            batch.build(
                &[
                    candidate(&a.request, "1234567890"),
                    candidate(&b.request, "2234567890"),
                ],
                &mut a.engine,
                &a.ctx,
                &mut a.audit,
            ),
            "aifina.auth.tax_hygiene_cross_inn_ban",
        )?;
    }
    a.check(ApprovedInCalendar, 1250, &[])?;
    b.check(ApprovedInCalendar, 450, &[])
}
