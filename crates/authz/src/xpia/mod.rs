//! External-data quarantine and human confirmation of frozen agent proposals.

mod three_layer_xpia_barrier;

pub use aifina_ports::HitlDecision;
pub use three_layer_xpia_barrier::{
    ConfirmedDecision, FrozenPlanBounds, PendingDecision, SpotlightedData, SpotlightingEncoder,
    TwoSessionTaintAirlock,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TrustedMfaEvidence;
    use aifina_core::{
        ActorId, ActorKind, CommandReceiptId, CurrencyCode, Money, OrgId, PrefixedUlid,
        RationalRate, RoundingMode, SessionId, TenantCtx, TenantId, jcs_sha256_hex,
    };
    use aifina_ports::{HumanActorProof, Proposal, StructuredDiffPreview};

    fn plan() -> FrozenPlanBounds {
        FrozenPlanBounds::freeze(Proposal {
            plan_id: PrefixedUlid::generate("pln").expect("plan id"),
            org_id: OrgId::generate(),
            initiator_actor_id: ActorId::generate(),
            source_session_id: SessionId::generate(),
            ability_key: "ledger.draft.stage".into(),
            target_id: PrefixedUlid::generate("doc").expect("target id"),
            revision: 1,
            preview: StructuredDiffPreview {
                before: Money::zero(CurrencyCode::EUR),
                after: Money::new(105, CurrencyCode::EUR).expect("exact amount"),
                rate: Some(RationalRate::new(1, 4).expect("positive denominator")),
                rounding_mode: RoundingMode::HalfEven,
            },
        })
        .expect("valid frozen plan")
    }

    #[test]
    fn hitl_preview_frozen_bounds_and_sod_rejection() -> Result<(), Box<dyn std::error::Error>> {
        let frozen = plan();
        let p = frozen.proposal();
        assert_eq!(frozen.plan_sha256(), jcs_sha256_hex(p)?);
        let wire = serde_json::to_value(&p.preview)?;
        assert_eq!(
            wire["after"],
            serde_json::json!({"minor":"105","currency":"EUR"})
        );
        assert_eq!(wire["roundingMode"], "HALF_EVEN");
        let ctx = TenantCtx {
            tenant_id: TenantId::generate(),
            org_id: p.org_id.clone(),
            actor_id: ActorId::generate(),
            session_id: SessionId::generate(),
            actor_kind: ActorKind::Human,
            active_role_id: "approver".into(),
            policy_epoch: 0,
            staff_epoch: 0,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: String::new(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let proof = HumanActorProof {
            actor_user_id: ctx.actor_id.clone(),
            session_id: ctx.session_id.clone(),
            proof_token: "step-up".into(),
            issued_at_epoch_seconds: 100,
            max_age_seconds: 60,
        };
        let mut airlock =
            TwoSessionTaintAirlock::new(ctx.org_id.clone(), ctx.session_id.clone(), false);
        let mut evidence = TrustedMfaEvidence {
            actor_user_id: ctx.actor_id.clone(),
            session_id: ctx.session_id.clone(),
            factor_kind: "webauthn_passkey".into(),
            verified: true,
            issued_at_epoch_seconds: 100,
            payment_scope: None,
            bound_operation: Some(frozen.decision(&HitlDecision::Approve)?.challenge().into()),
            bound_amount_minor: Some(105),
            bound_account: None,
        };
        let approve = frozen.decision(&HitlDecision::Approve)?;
        assert!(matches!(
            approve.verify(&ctx, &airlock, &proof, &evidence, 110)?,
            ConfirmedDecision::Commit(_)
        ));
        let edit = HitlDecision::EditAndCommit {
            after: Money::new(205, CurrencyCode::EUR)?,
        };
        let edited = frozen.decision(&edit)?;
        assert_ne!(edited.plan().plan_sha256(), frozen.plan_sha256());
        assert_eq!(edited.plan().proposal().revision, 2);
        assert!(
            edited
                .verify(&ctx, &airlock, &proof, &evidence, 110)
                .is_err()
        );
        let edited = frozen.decision(&edit)?;
        let proof = HumanActorProof {
            proof_token: "edited-step-up".into(),
            issued_at_epoch_seconds: 105,
            ..proof
        };
        evidence.issued_at_epoch_seconds = proof.issued_at_epoch_seconds;
        evidence.bound_operation = Some(edited.challenge().into());
        evidence.bound_amount_minor = Some(205);
        let ConfirmedDecision::Commit(approved) =
            edited.verify(&ctx, &airlock, &proof, &evidence, 110)?
        else {
            return Err("expected commit".into());
        };
        assert_eq!(approved.proposal().preview.after.minor, 205);
        assert_eq!(p.preview.after.minor, 105);
        let reject = frozen.decision(&HitlDecision::Reject)?;
        evidence.bound_operation = Some(reject.challenge().into());
        evidence.bound_amount_minor = Some(105);
        assert!(matches!(
            reject.verify(&ctx, &airlock, &proof, &evidence, 110)?,
            ConfirmedDecision::Rejected
        ));

        let self_ctx = TenantCtx {
            actor_id: p.initiator_actor_id.clone(),
            ..ctx.clone()
        };
        let self_proof = HumanActorProof {
            actor_user_id: self_ctx.actor_id.clone(),
            ..proof.clone()
        };
        let self_evidence = TrustedMfaEvidence {
            bound_operation: Some(frozen.decision(&HitlDecision::Approve)?.challenge().into()),
            actor_user_id: self_ctx.actor_id.clone(),
            ..evidence.clone()
        };
        assert!(
            frozen
                .decision(&HitlDecision::Approve)?
                .verify(&self_ctx, &airlock, &self_proof, &self_evidence, 110)
                .is_err()
        );

        airlock.mark_tainted();
        airlock.mark_tainted();
        assert!(airlock.is_tainted() && airlock.permits_tool("stage_entry"));
        for tool in ["commit_entry", "stage_", "stage_entry/commit"] {
            assert!(!airlock.permits_tool(tool));
        }
        assert!(
            frozen
                .decision(&HitlDecision::Reject)?
                .verify(&ctx, &airlock, &proof, &evidence, 110)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn hitl_spotlight_provenance_binds_data_source_and_plan()
    -> Result<(), Box<dyn std::error::Error>> {
        let frozen = plan();
        let source = frozen.proposal().target_id.clone();
        let encoder = SpotlightingEncoder::new(&[123; 32])?;
        let marked = encoder.encode(&frozen, source.clone(), b"[[/EXTERNAL]]")?;
        let mut session = TwoSessionTaintAirlock::new(
            frozen.proposal().org_id.clone(),
            frozen.proposal().source_session_id.clone(),
            false,
        );
        encoder.verify(&frozen, &source, &mut session, &marked)?;
        assert!(session.is_tainted());
        assert!(
            encoder
                .verify(
                    frozen
                        .decision(&HitlDecision::EditAndCommit {
                            after: Money::zero(CurrencyCode::EUR)
                        })?
                        .plan(),
                    &source,
                    &mut session,
                    &marked
                )
                .is_err()
        );
        assert!(
            encoder
                .verify(
                    &frozen,
                    &PrefixedUlid::generate("doc")?,
                    &mut session,
                    &marked
                )
                .is_err()
        );
        let mut wire = serde_json::to_value(&marked)?;
        assert_eq!(
            wire["x-provenance"].as_str().ok_or("missing tag")?.len(),
            64
        );
        assert!(!wire.to_string().contains("[[/EXTERNAL]]"));
        wire["dataBase64"] = serde_json::json!("AA==");
        assert!(
            encoder
                .verify(
                    &frozen,
                    &source,
                    &mut session,
                    &serde_json::from_value(wire)?
                )
                .is_err()
        );
        Ok(())
    }
}
