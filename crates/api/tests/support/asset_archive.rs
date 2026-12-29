//! Drive the archive policy and durable vault port from a committed outbox record.
use aifina_docs::archive::{
    retention_policy::RetentionRule,
    worm_custody_service::{CustodyMutation, guard_mutation},
};
use aifina_core::{ActorId, ActorKind, BusinessDate, OrgId, SessionId, scan_json_strict};
use aifina_org::pii_vault::{
    HoldBasis, PiiVaultAuthzContext, PiiVaultError, PiiVaultStore, RetentionBasis,
    RetentionHoldRecord, SubjectCategory, SubjectRecord, VaultStatus,
};
use aifina_ports::HumanActorProof;
use aifina_testkit::asset_history_scenario::{Res, register::ASSET};

fn ids(org: &OrgId) -> (String, String) {
    (
        org.as_str().replacen("org_", "pii_", 1),
        org.as_str().replacen("org_", "hld_", 1),
    )
}

pub(super) async fn protect(store: &impl PiiVaultStore<aifina_org::pii_vault::Ru152FzProfile>, org: &OrgId) -> Res {
    let (subject_id, hold_id) = ids(org);
    store
        .insert_subject_bundle(
            &SubjectRecord {
                id: subject_id.clone(),
                org_id: org.to_string(),
                party_id: None,
                subject_category: SubjectCategory::SoleProprietor,
                vault_status: VaultStatus::Active,
                max_retention_basis: RetentionBasis::FixedAsset5yPostExit,
                effective_retain_until: None,
                active_statutory_hold: true,
                litigation_hold: false,
                pending_destruction_op_id: None,
                pending_destruction_slot: None,
                pending_op_state_json: None,
                consent_revoked_at: None,
                shredded_at: None,
                created_at: 1000,
            },
            &[],
            &[],
            &[],
        )
        .await?;
    let open = store
        .register_retention_hold(&RetentionHoldRecord {
            id: hold_id,
            org_id: org.to_string(),
            subject_id: subject_id.clone(),
            hold_basis: HoldBasis::FixedAsset5yPostExit,
            hold_ref_id: ASSET.into(),
            retain_years_after_release: 5,
            opened_at: 1000,
            released_at: None,
            released_by_actor_id: None,
        })
        .await?;
    assert!(open.active_statutory_hold);
    assert_eq!(open.effective_retain_until, None);
    Ok(())
}

pub(super) async fn consume(store: &impl PiiVaultStore<aifina_org::pii_vault::Ru152FzProfile>, org: &OrgId, payload: &str) -> Res {
    let (subject_id, hold_id) = ids(org);
    scan_json_strict(payload.as_bytes())?;
    let event: serde_json::Value = serde_json::from_str(payload)?;
    assert_eq!(event["assetId"], ASSET);
    let exit = BusinessDate::parse(event["disposedOn"].as_str().ok_or("exit")?)?;
    let period = BusinessDate::parse("2026-02-28")?;
    let policy = RetentionRule::Fa5yPostExit;
    assert_eq!(policy.horizon(period, None)?, None);
    let horizon = policy.horizon(period, Some(exit))?;
    let last = BusinessDate::parse("2031-12-31")?;
    assert_eq!(horizon, Some(last));
    let op = CustodyMutation::DeleteBlob;
    let err = guard_mutation(op, horizon, last)
        .err()
        .ok_or("last protected day")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (423, "aifina.archive.legal_hold_locked")
    );
    guard_mutation(op, horizon, last.checked_add_days(1)?)?;
    let ms = exit.to_utc_midnight_ms()?;
    let actor = ActorId::from_parts(1, 0, 187);
    let auth = PiiVaultAuthzContext {
        org_id: org.clone(),
        actor_id: actor.to_string(),
        actor_kind: ActorKind::Human,
        can_read_subject: true,
        can_read_statutory_archive: true,
        can_shred_subject: false,
        human_proof: Some(HumanActorProof {
            actor_user_id: actor,
            session_id: SessionId::generate(),
            proof_token: "fixture-step-up".into(),
            issued_at_epoch_seconds: ms / 1000,
            max_age_seconds: 300,
        }),
        now_epoch_secs: ms / 1000,
    };
    for attempt in 0..2 {
        auth.verify_human_mfa("pii.retention_hold.release")?;
        let result = store
            .release_retention_hold(
                org.as_str(),
                &subject_id,
                &hold_id,
                &auth.actor_id,
                exit.inner().year(),
                ms,
            )
            .await;
        if attempt == 0 {
            assert!(!result?.active_statutory_hold);
        } else {
            let PiiVaultError::Storage(message) = result.err().ok_or("duplicate release")? else {
                return Err("wrong redelivery failure".into());
            };
            assert_eq!(
                message,
                format!("open retention hold '{hold_id}' not found for subject '{subject_id}'")
            );
        }
        let (subject, _, _, holds) = store.load_subject_state(org.as_str(), &subject_id).await?;
        let [hold] = holds.as_slice() else {
            return Err("hold count".into());
        };
        assert_eq!(hold.hold_ref_id, ASSET);
        assert_eq!(hold.released_at, Some(ms));
        assert_eq!(
            hold.released_by_actor_id.as_deref(),
            Some(auth.actor_id.as_str())
        );
        assert_eq!(
            subject.effective_retain_until.as_deref(),
            Some("2032-01-01")
        );
        assert!(!subject.active_statutory_hold);
    }
    Ok(())
}
