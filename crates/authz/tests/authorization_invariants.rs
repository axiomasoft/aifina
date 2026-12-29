//! Authorization invariants for dual control, proof binding, grants, and sensitive data.
//! - Dual-control final execution verifies approval status, digest, both signer epochs, and one-time consumption.
//! - Unsigned bank draft egress rejects unbound `HumanActorProof` (`binding = None`).
//! - Server-derived ledger sensitivity (`derive_ledger_sensitivity`).
//! - Warm `ZeroTtlSnapshotCache` immediately expires `external_auditor` past `valid_to` without rules_version bump.
//! - `JournalLineRow` and `PayrollPostingBucket` obey L0 decimal-string Money wire contract (> 2^53-1).
//! - `BoundaryFreePayloadValidator::validate_query` rejects percent-encoded forbidden query keys.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use aifina_authz::{
    AdaptiveSodEngine, AiForbiddenCommitGuard, ApprovalDecision, ApprovalStatus,
    BoundaryFreePayloadValidator, EXTERNAL_AUDITOR_MAX_GRANT_SECS, ExecutionPhase,
    InMemorySodAuditSink, JournalLineRow, MandatorySecurityRewriter, PayrollPostingBucket,
    PersonaId, PersonaRoleRegistry, SensitivityLevel, SodExecutionContext, SodGovernanceMode,
    TrustedMfaEvidence, UserRoleAssignment, ZeroTtlSnapshotCache,
};
use aifina_core::{ActorId, ActorKind, CurrencyCode, Money, OrgId, SessionId};
use aifina_ports::HumanActorProof;
use serde_json::Value;

#[test]
fn dual_control_final_execution_verifies_decision_digest_epochs_and_one_time_use()
-> Result<(), Box<dyn std::error::Error>> {
    let org = OrgId::parse("org_01J00000000000000000000051").map_err(|e| e.to_string())?;
    let mut engine = AdaptiveSodEngine::default();
    let mut audit = InMemorySodAuditSink::default();
    let t0 = 1_775_800_000i64;

    let mut ctx = SodExecutionContext::new(
        org.clone(),
        "usr_first",
        "bank.payment.sign_send",
        "command_resource",
        "pay_01",
        t0,
    );
    ctx.mode = Some(SodGovernanceMode::ControlledMatrix);
    ctx.requires_dual_control = true;
    ctx.operation_digest = Some("digest_exact".to_owned());
    ctx.live_staff_epochs = BTreeMap::from([
        ("usr_first".to_owned(), 3u64),
        ("usr_second".to_owned(), 7u64),
    ]);

    // 1. Bogus / nonexistent approvalId is rejected even with no SoD conflict.
    ctx.completed_approval_id = Some("apr_fabricated".to_owned());
    assert!(
        engine.evaluate_and_record(&ctx, None, &mut audit).is_err(),
        "bogus approvalId must fail closed"
    );

    // 2. Pending approval is rejected before second decision.
    let apr = engine.approvals.create_pending(
        org.clone(),
        "command_resource",
        "pay_01",
        "bank.payment.sign_send",
        "digest_exact",
        "usr_first",
        3,
        "usr_second",
        None,
        t0,
        None,
    )?;
    ctx.completed_approval_id = Some(apr.approval_id.clone());
    assert!(
        engine.evaluate_and_record(&ctx, None, &mut audit).is_err(),
        "pending approval must fail closed"
    );

    // 3. Rejected approval is rejected.
    let apr_rej = engine.approvals.create_pending(
        org.clone(),
        "command_resource",
        "pay_01",
        "bank.payment.sign_send",
        "digest_exact",
        "usr_first",
        3,
        "usr_second",
        None,
        t0,
        None,
    )?;
    assert_ne!(apr.approval_id, apr_rej.approval_id);
    assert!(aifina_core::PrefixedUlid::parse_with_prefix("apr", &apr.approval_id).is_ok());
    engine
        .approvals
        .decide(
            &apr_rej.approval_id,
            &org,
            "usr_second",
            "digest_exact",
            ApprovalDecision::Reject,
            |u| ctx.live_staff_epochs.get(u).copied().unwrap_or(1),
        )
        .map_err(|e| e.to_string())?;
    ctx.completed_approval_id = Some(apr_rej.approval_id);
    assert!(
        engine.evaluate_and_record(&ctx, None, &mut audit).is_err(),
        "rejected approval must fail closed"
    );

    // 4. Approve original, test tampered digest, bumped second signer epoch, then valid one-time use + replay block.
    engine
        .approvals
        .decide(
            &apr.approval_id,
            &org,
            "usr_second",
            "digest_exact",
            ApprovalDecision::Approve,
            |u| ctx.live_staff_epochs.get(u).copied().unwrap_or(1),
        )
        .map_err(|e| e.to_string())?;

    ctx.completed_approval_id = Some(apr.approval_id.clone());
    ctx.operation_digest = Some("digest_tampered".to_owned());
    let err_dig = engine
        .evaluate_and_record(&ctx, None, &mut audit)
        .err()
        .ok_or_else(|| "expected digest mismatch error".to_owned())?;
    assert_eq!(err_dig.code, "aifina.conflict.revision_mismatch");

    // Second approver epoch bumped -> revoked!
    let apr_ep = engine.approvals.create_pending(
        org.clone(),
        "command_resource",
        "pay_01",
        "bank.payment.sign_send",
        "digest_exact",
        "usr_first",
        3,
        "usr_second",
        None,
        t0,
        None,
    )?;
    engine
        .approvals
        .decide(
            &apr_ep.approval_id,
            &org,
            "usr_second",
            "digest_exact",
            ApprovalDecision::Approve,
            |u| ctx.live_staff_epochs.get(u).copied().unwrap_or(1),
        )
        .map_err(|e| e.to_string())?;
    let mut ctx_revoked = ctx.clone();
    ctx_revoked.operation_digest = Some("digest_exact".to_owned());
    ctx_revoked.completed_approval_id = Some(apr_ep.approval_id);
    ctx_revoked
        .live_staff_epochs
        .insert("usr_second".to_owned(), 8);
    let err_ep = engine
        .evaluate_and_record(&ctx_revoked, None, &mut audit)
        .err()
        .ok_or_else(|| "expected second signer epoch revocation".to_owned())?;
    assert_eq!(err_ep.code, "aifina.auth.partner_staff_revoked");

    // Exact match succeeds ONCE and marks approval Consumed.
    ctx.operation_digest = Some("digest_exact".to_owned());
    let ok = engine
        .evaluate_and_record(&ctx, None, &mut audit)
        .map_err(|e| e.to_string())?;
    assert!(ok.allowed);
    let consumed = engine
        .approvals
        .list_for_org(&org)
        .into_iter()
        .find(|a| a.approval_id == apr.approval_id)
        .ok_or_else(|| "missing approval".to_owned())?;
    assert_eq!(consumed.status, ApprovalStatus::Consumed);

    // Second execution with same approvalId is rejected (one-time consumption).
    let err_replay = engine
        .evaluate_and_record(&ctx, None, &mut audit)
        .err()
        .ok_or_else(|| "expected replay rejection".to_owned())?;
    assert_eq!(err_replay.code, "aifina.conflict.revision_mismatch");
    Ok(())
}

#[test]
fn unsigned_bank_draft_requires_bound_proof() -> Result<(), String> {
    let actor = ActorId::parse("usr_01J00000000000000000000052").map_err(|e| e.to_string())?;
    let session = SessionId::parse("ses_01J00000000000000000000052").map_err(|e| e.to_string())?;
    let now = 1_775_800_000i64;
    let proof = HumanActorProof {
        actor_user_id: actor.clone(),
        session_id: session.clone(),
        proof_token: "mfa_unbound".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    };
    let legacy_ev = TrustedMfaEvidence {
        actor_user_id: actor.clone(),
        session_id: session.clone(),
        factor_kind: "webauthn_passkey".to_owned(),
        verified: true,
        issued_at_epoch_seconds: now - 5,
        payment_scope: None,
        bound_operation: None,
        bound_amount_minor: None,
        bound_account: None,
    };

    let err = AiForbiddenCommitGuard::check(
        ExecutionPhase::Tx2Commit,
        "bank.draft.push_unsigned",
        ActorKind::Human,
        false,
        Some(&proof),
        Some(&legacy_ev),
        &actor,
        &session,
        None,
        now,
    )
    .err()
    .ok_or_else(|| "unbound bank.draft.push_unsigned must fail closed".to_owned())?;
    assert_eq!(err.code, "aifina.auth.ai_execution_forbidden");
    Ok(())
}

#[test]
fn warm_cache_expires_auditor_at_valid_to_without_rules_version_bump() -> Result<(), String> {
    let org = OrgId::parse("org_01J00000000000000000000053").map_err(|e| e.to_string())?;
    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    let t0 = 1_775_800_000i64;
    let valid_to = t0 + EXTERNAL_AUDITOR_MAX_GRANT_SECS;
    reg.grant_role_to_user(
        UserRoleAssignment {
            id: "asn_aud_90d".to_owned(),
            org_id: org.clone(),
            user_id: "usr_aud".to_owned(),
            role_id: "builtin.auditor".to_owned(),
            valid_from_secs: t0,
            valid_to_secs: Some(valid_to),
            granted_by: "usr_owner".to_owned(),
            grant_reason: "annual_audit".to_owned(),
        },
        |_| Ok(()),
    )
    .map_err(|e| e.to_string())?;

    let mut cache = ZeroTtlSnapshotCache::default();
    let scope = vec!["*".to_owned()];
    let grants = BTreeSet::new();
    let rv_before = reg.rules_version(&org);

    // Warm cache before expiry succeeds.
    let snap = cache
        .get_or_refresh(
            &reg,
            &org,
            "usr_aud",
            ActorKind::Human,
            false,
            PersonaId::ExternalAuditor,
            &scope,
            &grants,
            valid_to - 1,
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(snap.next_transition_at_secs, Some(valid_to));

    // At exact valid_to (NO rules_version bump!), cache MUST reject immediately.
    assert_eq!(reg.rules_version(&org), rv_before);
    let expired = cache.get_or_refresh(
        &reg,
        &org,
        "usr_aud",
        ActorKind::Human,
        false,
        PersonaId::ExternalAuditor,
        &scope,
        &grants,
        valid_to,
    );
    assert!(
        expired.is_err(),
        "warm cache must not extend expired auditor past valid_to"
    );
    Ok(())
}

#[test]
fn ledger_money_uses_decimal_strings_and_sensitivity_is_derived_server_side() -> Result<(), String>
{
    let huge_minor: i64 = 9_007_199_254_740_993; // > JS MAX_SAFE_INTEGER (2^53 - 1)
    let row = JournalLineRow {
        entry_id: "jrn_1".to_owned(),
        line_id: "jln_1".to_owned(),
        account_code: "26".to_owned(),
        direction_id: None,
        debit: Money {
            minor: huge_minor,
            currency: CurrencyCode::RUB,
        },
        credit: Money::zero(CurrencyCode::RUB),
        is_sensitive_entry: true,
        is_executive_secret: true,
        executive_resource_id: Some("pay_exec_01".to_owned()),
    };

    assert_eq!(
        MandatorySecurityRewriter::derive_ledger_sensitivity(std::slice::from_ref(&row)),
        SensitivityLevel::ExecutivePayroll
    );

    let val: Value = serde_json::to_value(&row).map_err(|e| e.to_string())?;
    assert_eq!(val["debit"]["minor"], Value::String(huge_minor.to_string()));
    assert_eq!(val["debit"]["currency"], Value::String("RUB".to_owned()));
    assert_eq!(val["credit"]["minor"], Value::String("0".to_owned()));
    assert_eq!(val["credit"]["currency"], Value::String("RUB".to_owned()));
    assert!(val.get("debitMinor").is_none());
    assert!(val.get("creditMinor").is_none());

    let bucket = PayrollPostingBucket {
        direction_id: None,
        cost_account: "26".to_owned(),
        distinct_people: 3,
        total_gross_minor: i128::from(huge_minor),
        rolled_up: true,
    };
    let bval: Value = serde_json::to_value(&bucket).map_err(|e| e.to_string())?;
    assert_eq!(
        bval["totalGrossMinor"],
        Value::String(huge_minor.to_string())
    );
    Ok(())
}

#[test]
fn rejects_percent_encoded_boundary_query_keys() -> Result<(), String> {
    for encoded in [
        "org%5Fid=org_other",
        "%6f%72%67Id=org_other",
        "actor%5fid=usr_spoof",
        "tenant%5FId=ten_x&%74%65%6e%61%6e%74%5f%69%64=ten_x",
        "policy%5fepoch=99",
        "filter%5Borg_id%5D=org_other",
        "filter.orgId=org_other",
    ] {
        let err = BoundaryFreePayloadValidator::validate_query(Some(encoded))
            .err()
            .ok_or_else(|| format!("must reject encoded query `{encoded}`"))?;
        assert_eq!(err.code, "aifina.validation.boundary_arg_forbidden");
    }
    assert!(
        BoundaryFreePayloadValidator::validate_query(Some("sensitivity=commercial&limit=50"))
            .is_ok()
    );
    Ok(())
}
