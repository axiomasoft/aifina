//! Exercise the transaction's CommitAuthorizer with a live Tier 2 approval grant.
//! The posting privilege and the MFA-bearing approval privilege are distinct.
use aifina_api::authz_runtime::AuthzRuntime;
use aifina_authz::{
    DelegationRecord, Pdp, PersonaId, PreparedAuthzCommand, SodGovernanceMode, TrustedMfaEvidence,
    UserRoleAssignment, WriteTier,
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, Money, OrgId, PrefixedUlid, SessionId, TenantCtx,
    canonicalize_jcs_string,
};
use aifina_ports::{CommandBus, HitlDecision, HumanActorProof, Proposal, StructuredDiffPreview};
use aifina_store_sqlite::adapters::hitl::{Action, CommitAuthorizer, Source};
use serde_json::json;
use std::sync::Arc;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) const LINES:&str="SELECT l.book_code||':'||l.side||':'||a.code||':'||l.amount_minor||':'||l.currency
        FROM fin_journal_line l JOIN fin_account_version a ON (a.org_id,a.id)=(l.org_id,l.account_version_id)
        JOIN fin_entry_seal s ON (s.org_id,s.entry_id)=(l.org_id,l.entry_id)
        WHERE l.org_id=$1 ORDER BY l.book_code,l.line_no";
const APPROVE: &str = "authz.approval.decide";
const POST: &str = "doc.primary.post";
const DENIED: &str = "aifina.auth.permission_denied";
const PROOF: &str = "aifina.auth.ai_execution_forbidden";

pub(super) fn grant(auth: &AuthzRuntime, c: &TenantCtx) -> Test {
    auth.grant_role(
        UserRoleAssignment {
            id: PrefixedUlid::generate("asn")?.to_string(),
            org_id: c.org_id.clone(),
            user_id: c.actor_id.to_string(),
            role_id: PersonaId::ChiefAccountant.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: ActorId::generate().to_string(),
            grant_reason: "Document approval".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(())
}
pub(super) fn person(c: &TenantCtx) -> TenantCtx {
    TenantCtx {
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        correlation_id: CommandReceiptId::generate(),
        ..c.clone()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Valid,
    Missing,
    Expired,
    WrongOperation,
    Revoked,
    SelfApproval,
    SharedSession,
    Foreign,
    Revision,
    Tainted,
}

fn policy(c: &TenantCtx, delegated: bool, case: Case, now: i64) -> Test<Arc<CommitAuthorizer>> {
    let auth = AuthzRuntime::default();
    let principal = if delegated { person(c) } else { c.clone() };
    grant(&auth, &principal)?;
    let snapshot = auth.compile_snapshot_for_ctx(&principal, now)?;
    let epoch = snapshot.rules_version;
    let prepared = PreparedAuthzCommand {
        ability_key: APPROVE.into(),
        prepared_rules_version: epoch,
        abac: Default::default(),
    };
    let decision = Pdp.evaluate(&snapshot, epoch, APPROVE, &prepared.abac);
    assert!(decision.obligations.is_some_and(|o| o.requires_mfa));
    let delegation = if delegated {
        let mut record = DelegationRecord::create_one_hop(
            c.org_id.clone(),
            principal.actor_id.to_string(),
            c.actor_id.to_string(),
            APPROVE,
            now + 300,
            epoch,
            false,
            snapshot.has_effective_ability(APPROVE),
        )?;
        auth.set_session_principal_attribution(
            &c.session_id,
            Some(record.from_user_id.clone()),
            None,
        );
        if case == Case::Revoked {
            record.revoked_at_secs = Some(now)
        }
        Some(record)
    } else {
        if case == Case::Revoked {
            auth.with_lock(|s| {
                Ok(s.registry.revoke_user_role(
                    &c.org_id,
                    c.actor_id.as_str(),
                    PersonaId::ChiefAccountant.builtin_role_key(),
                ))
            })?;
        }
        None
    };
    Ok(Arc::new(move |subject, ms| {
        let live = auth.compile_snapshot_for_ctx(&principal, ms / 1000)?;
        if let Some(record) = &delegation {
            let ids = record.verify_active(
                ms / 1000,
                live.rules_version,
                live.has_effective_ability(APPROVE),
            )?;
            assert!(ids.contains(subject.actor_id.as_str()));
            assert_eq!(
                auth.with_lock(|s| Ok(s.resolve_verified_principal(subject)))?,
                record.from_user_id
            );
        }
        let verdict = Pdp.verify_prepared_at_commit(&prepared, &live, live.rules_version);
        verdict.denial.map_or(Ok(()), Err)
    }))
}

pub(super) async fn exercise(
    bus: &dyn CommandBus,
    agent: &TenantCtx,
    source: &Source,
    delegated: bool,
    tainted: Option<&TenantCtx>,
    pending: Option<(Proposal, [u8; 32])>,
) -> Test {
    use Case::*;
    assert_eq!(
        aifina_authz::lookup_ability(APPROVE)
            .ok_or("approval")?
            .write_tier,
        WriteTier::Tier2Commit
    );
    let now = jiff::Timestamp::now();
    let secs = now.as_second();
    let parent = DelegationRecord::create_one_hop(
        agent.org_id.clone(),
        ActorId::generate().to_string(),
        ActorId::generate().to_string(),
        APPROVE,
        secs + 300,
        1,
        false,
        true,
    )?;
    let err = DelegationRecord::create_one_hop(
        agent.org_id.clone(),
        parent.to_user_id,
        ActorId::generate().to_string(),
        APPROVE,
        secs + 300,
        1,
        true,
        true,
    )
    .err()
    .ok_or("second hop")?;
    assert_eq!((err.status, err.code.as_str()), (403, DENIED));
    let reject = pending.is_some();
    let (proposal, token_digest) = match pending {
        Some(stored) => stored,
        None => proposal(agent, source)?,
    };
    let action = |authorize| Action {
        authorize,
        proposal: proposal.clone(),
        token_digest,
        expires: now.as_millisecond() + 300_000,
        source: source.clone(),
        account: "26".into(),
        initial_account: "26".into(),
        choice: None,
        response: r#"{"resultType":"input_required"}"#.into(),
    };
    if !reject {
        let runtime = AuthzRuntime::default();
        grant(&runtime, agent)?;
        let prepare = action(Arc::new(move |ctx, ms| {
            let (_, denial) =
                runtime.evaluate_and_record_trace(ctx, POST, &Default::default(), ms / 1000)?;
            denial.map_or(Ok(()), Err)
        }));
        let result = prepare
            .dispatch(bus, agent, CommandReceiptId::generate().to_string())
            .await?;
        assert_eq!(result, json!({"resultType":"input_required"}));
    }
    let decision = if reject { "reject" } else { "approve" };
    let approval = |c: &TenantCtx, case: Case| -> Test<Action> {
        let mut a = action(policy(c, delegated, case, secs)?);
        let choice = if reject {
            HitlDecision::Reject
        } else {
            HitlDecision::Approve
        };
        let mut operation = a.challenge(&choice)?;
        if case == WrongOperation {
            operation = a.challenge(&if reject {
                HitlDecision::Approve
            } else {
                HitlDecision::Reject
            })?
        }
        if case == Revision {
            a.proposal.revision = 2;
            operation = a.challenge(&choice)?;
            a.proposal.revision = 1;
        }
        let at = if case == Expired { secs - 301 } else { secs };
        let proof = HumanActorProof {
            actor_user_id: c.actor_id.clone(),
            session_id: c.session_id.clone(),
            issued_at_epoch_seconds: at,
            proof_token: if case == Missing {
                String::new()
            } else {
                PrefixedUlid::generate("mfa")?.to_string()
            },
            max_age_seconds: 300,
        };
        let evidence: TrustedMfaEvidence = serde_json::from_value(
            json!({"actorUserId":c.actor_id,"sessionId":c.session_id,
            "issuedAtEpochSeconds":at,"factorKind":"webauthn_passkey","verified":true,"boundOperation":operation}),
        )?;
        a.choice = Some((choice, proof, evidence));
        a.response = canonicalize_jcs_string(
            &json!({"decision":decision,"revision":1,"resultType":"completed","planId":proposal.plan_id}),
        )?;
        Ok(a)
    };
    for (case, code) in [
        (Missing, PROOF),
        (Expired, PROOF),
        (WrongOperation, DENIED),
        (Revoked, DENIED),
        (SelfApproval, PROOF),
        (SharedSession, PROOF),
        (Foreign, PROOF),
        (Revision, DENIED),
    ] {
        let mut c = person(agent);
        match case {
            SelfApproval => c.actor_id = agent.actor_id.clone(),
            SharedSession => c.session_id = agent.session_id.clone(),
            Foreign => c.org_id = OrgId::generate(),
            _ => {}
        }
        let error = approval(&c, case)?
            .dispatch(bus, &c, CommandReceiptId::generate().to_string())
            .await
            .err()
            .ok_or("invalid approval")?;
        assert_eq!(
            (error.status, error.code.as_str()),
            (403, code),
            "{delegated} {case:?}: {error}"
        );
    }
    if let Some(ctx) = tainted {
        let c = TenantCtx {
            correlation_id: CommandReceiptId::generate(),
            ..ctx.clone()
        };
        let err = approval(&c, Tainted)?
            .dispatch(bus, &c, CommandReceiptId::generate().to_string())
            .await
            .err()
            .ok_or("tainted approver")?;
        assert_eq!((err.status, err.code.as_str()), (403, DENIED));
    }
    let mut c = person(agent);
    let key = CommandReceiptId::generate().to_string();
    for _ in 0..2 {
        c.correlation_id = CommandReceiptId::generate();
        let reply = approval(&c, Valid)?.dispatch(bus, &c, key.clone()).await?;
        assert_eq!(reply["decision"], decision);
        assert_eq!(reply["revision"], 1);
        assert_eq!(reply["resultType"], "completed");
    }
    if reject {
        c.correlation_id = CommandReceiptId::generate();
        let err = approval(&c, Valid)?
            .dispatch(bus, &c, CommandReceiptId::generate().to_string())
            .await
            .err()
            .ok_or("spent token accepted")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (410, "aifina.tx2.plan_terminal")
        );
    }
    Ok(())
}

pub(super) fn proposal(agent: &TenantCtx, source: &Source) -> Test<(Proposal, [u8; 32])> {
    let proposal = Proposal {
        plan_id: PrefixedUlid::generate("pln")?,
        org_id: agent.org_id.clone(),
        initiator_actor_id: agent.actor_id.clone(),
        source_session_id: agent.session_id.clone(),
        ability_key: POST.into(),
        target_id: PrefixedUlid::parse("doc_01J00000000000000000000023")?,
        revision: 1,
        preview: StructuredDiffPreview {
            before: Money::zero(source.gross.currency),
            after: source.gross,
            rate: Some(source.rate),
            rounding_mode: source.rounding,
        },
    };
    let mut token_digest = [0; 32];
    getrandom::fill(&mut token_digest).map_err(|e| e.to_string())?;
    Ok((proposal, token_digest))
}
