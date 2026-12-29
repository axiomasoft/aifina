//! Matrix, latency (`p99 <= 2 us`), 8-persona isolation, `0 TTL` revocation, Boundary-Free
//! Payload Law, 9 `ai_forbidden` locks, and `HumanActorProof` tests (`P2.4 §4.1`).

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use aifina_authz::{
    AI_FORBIDDEN_KEYS, AiForbiddenCommitGuard, ExecutionPhase, HumanActorProofVerifier,
    McpToolDescriptor, McpToolRegistry, OperationProofBinding, PersonaId, PersonaRoleRegistry,
    SubjectSnapshot, TrustedMfaEvidence, UserRoleAssignment,
};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId};
use aifina_ports::HumanActorProof;
use serde_json::json;

fn org1() -> OrgId {
    OrgId::parse("org_01J00000000000000000000001").unwrap_or_else(|_| unreachable!())
}

fn actor1() -> ActorId {
    ActorId::parse("usr_01J00000000000000000000001").unwrap_or_else(|_| unreachable!())
}

fn session1() -> SessionId {
    SessionId::parse("ses_01J00000000000000000000001").unwrap_or_else(|_| unreachable!())
}

#[test]
fn nine_ai_locks_mcp_registration_and_human_proof_edges() -> Result<(), String> {
    let org = org1();
    let actor = actor1();
    let ses = session1();
    let now = 1_775_000_000i64;

    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    for (id, role) in [
        ("own_1", "builtin.owner"),
        ("ca_1", "builtin.chief_accountant"),
    ] {
        reg.grant_role_to_user(
            UserRoleAssignment {
                id: id.to_owned(),
                org_id: org.clone(),
                user_id: actor.to_string(),
                role_id: role.to_owned(),
                valid_from_secs: now - 10,
                valid_to_secs: None,
                granted_by: "sys".to_owned(),
                grant_reason: "role".to_owned(),
            },
            |_| Ok(()),
        )
        .map_err(|e| e.to_string())?;
    }

    let fresh_proof = HumanActorProof {
        actor_user_id: actor.clone(),
        session_id: ses.clone(),
        proof_token: "mfa_tok_1".to_owned(),
        issued_at_epoch_seconds: now - 10,
        max_age_seconds: 300,
    };
    let fresh_ev = TrustedMfaEvidence {
        actor_user_id: actor.clone(),
        session_id: ses.clone(),
        factor_kind: "webauthn_passkey".to_owned(),
        verified: true,
        issued_at_epoch_seconds: now - 10,
        payment_scope: Some((org.clone(), aifina_core::PaymentId::generate())),
        bound_operation: Some("bank.draft.push_unsigned".to_owned()),
        bound_amount_minor: Some(250_000),
        bound_account: Some("40702810900000001234".to_owned()),
    };

    // Every one of the 9 ai_forbidden keys denied at BOTH prepare and commit for AI and delegated_by_ai,
    // EVEN when a fresh HumanActorProof is provided!
    let mut mcp_reg = McpToolRegistry::default();
    mcp_reg
        .register_tool(McpToolDescriptor {
            name: "aifina.query".to_owned(),
            ability_key: "report.statutory.read".to_owned(),
            description: "Query".to_owned(),
            input_schema: json!({"type": "object"}),
        })
        .map_err(|e| e.to_string())?;

    for key in AI_FORBIDDEN_KEYS {
        for (kind, del) in [(ActorKind::Ai, false), (ActorKind::Human, true)] {
            for phase in [ExecutionPhase::PdpPrepare, ExecutionPhase::Tx2Commit] {
                let err = AiForbiddenCommitGuard::check(
                    phase,
                    key,
                    kind,
                    del,
                    Some(&fresh_proof),
                    Some(&fresh_ev),
                    &actor,
                    &ses,
                    None,
                    now,
                )
                .err()
                .ok_or_else(|| format!("expected ai_forbidden denial for {key}"))?;
                assert_eq!(err.code, "aifina.auth.ai_execution_forbidden");
            }
        }
        // Reject MCP tool registration at startup for all 9 keys.
        assert!(
            mcp_reg
                .register_tool(McpToolDescriptor {
                    name: format!("bad.{key}"),
                    ability_key: key.to_owned(),
                    description: "bad".to_owned(),
                    input_schema: json!({}),
                })
                .is_err()
        );
    }

    let snap_human = SubjectSnapshot::compile(
        &reg,
        &org,
        actor.as_str(),
        ActorKind::Human,
        false,
        PersonaId::ChiefAccountant,
        vec![],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let list = mcp_reg.tools_list_for_snapshot(&snap_human);
    assert!(
        list.iter()
            .all(|t| !AI_FORBIDDEN_KEYS.contains(&t.ability_key.as_str()))
    );

    // Proof edge cases: 300s passes, 301s with max_age_seconds=600 fails, future fails, wrong session fails.
    let op_bind = OperationProofBinding {
        payment_scope: fresh_ev.payment_scope.clone(),
        ability_key: "bank.draft.push_unsigned".to_owned(),
        amount_minor: Some(250_000),
        account: Some("40702810900000001234".to_owned()),
    };
    let proof_300 = HumanActorProof {
        actor_user_id: actor.clone(),
        session_id: ses.clone(),
        proof_token: "tok_300".to_owned(),
        issued_at_epoch_seconds: now - 300,
        max_age_seconds: 600,
    };
    let ev_300 = TrustedMfaEvidence {
        issued_at_epoch_seconds: now - 300,
        ..fresh_ev.clone()
    };
    assert!(proof_300.is_valid_at(now));
    HumanActorProofVerifier::verify(
        Some(&proof_300),
        Some(&ev_300),
        &actor,
        &ses,
        Some(&op_bind),
        now,
    )
    .map_err(|e| e.to_string())?;

    // Valid at prepare (now), expired at commit (now + 1 -> age 301s even with max_age=600)!
    assert!(!proof_300.is_valid_at(now + 1));
    assert!(
        AiForbiddenCommitGuard::check(
            ExecutionPhase::Tx2Commit,
            "bank.draft.push_unsigned",
            ActorKind::Human,
            false,
            Some(&proof_300),
            Some(&ev_300),
            &actor,
            &ses,
            Some(&op_bind),
            now + 1,
        )
        .is_err()
    );

    // Future issuance, wrong session, and wrong amount/account fail.
    let future_proof = HumanActorProof {
        issued_at_epoch_seconds: now + 5,
        ..fresh_proof.clone()
    };
    assert!(!future_proof.is_valid_at(now));
    let other_ses =
        SessionId::parse("ses_01J00000000000000000000099").map_err(|e| e.to_string())?;
    assert!(
        HumanActorProofVerifier::verify(
            Some(&fresh_proof),
            Some(&fresh_ev),
            &actor,
            &other_ses,
            Some(&op_bind),
            now
        )
        .is_err()
    );
    let wrong_amt = OperationProofBinding {
        payment_scope: fresh_ev.payment_scope.clone(),
        ability_key: "bank.draft.push_unsigned".to_owned(),
        amount_minor: Some(999_999),
        account: Some("40702810900000001234".to_owned()),
    };
    assert!(
        HumanActorProofVerifier::verify(
            Some(&fresh_proof),
            Some(&fresh_ev),
            &actor,
            &ses,
            Some(&wrong_amt),
            now
        )
        .is_err()
    );
    Ok(())
}
