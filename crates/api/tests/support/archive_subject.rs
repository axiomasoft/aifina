//! Shared vault contract, run against each host's real store and immutable custody.
//! Kept in integration support so testkit does not depend on the API worker.
use aifina_api::workers::crypto_shredding_scheduler::run_expiry_sweep_for_org;
use aifina_docs::archive::retention_policy::RetentionRule;
use ed25519_dalek::SigningKey;
use aifina_core::{ActorId, ActorKind, BusinessDate, OrgId, SessionId};
use aifina_org::pii_vault::*;
use aifina_ports::{FileCustodyPort, HumanActorProof};
use std::sync::Arc;
use aifina_testkit::archive_retention_scenario::*;
use zeroize::Zeroizing;

// Both databases independently use UTC today for destruction, even with an injected worker clock.
const DISPUTE: &str = "hld_01J00000000000000000000012";

fn seconds(day: &str) -> Res<i64> {
    Ok(BusinessDate::parse(day)?.to_utc_midnight_ms()? / 1000)
}

fn auth(org: &OrgId, day: &str) -> Res<PiiVaultAuthzContext> {
    let actor = ActorId::from_parts(1000, 0, 1);
    let now = seconds(day)?;
    Ok(PiiVaultAuthzContext {
        org_id: org.clone(),
        actor_id: actor.to_string(),
        actor_kind: ActorKind::Human,
        can_read_subject: true,
        can_read_statutory_archive: true,
        can_shred_subject: true,
        human_proof: Some(HumanActorProof {
            actor_user_id: actor,
            session_id: SessionId::generate(),
            proof_token: "test-step-up".into(),
            issued_at_epoch_seconds: now,
            max_age_seconds: 300,
        }),
        now_epoch_secs: now,
    })
}

#[derive(Default)]
pub(super) struct Vault {
    pub(super) keys: Arc<InMemoryExternalRetentionKeyring>,
}

impl Vault {
    fn service<S: PiiVaultStore>(
        &self,
        store: &Arc<S>,
        cas: Arc<dyn FileCustodyPort>,
    ) -> PiiVaultService<S> {
        PiiVaultService::new(
            store.clone(),
            self.keys.clone(),
            Arc::new(aifina_render::TypstDocumentRenderAdapter::new()),
            cas,
            SigningKey::from_bytes(&[17; 32]),
            Rkn179EntityDetails {
                legal_name: "Test Operator".into(),
                inn: "7707083893".into(),
                address: "Test".into(),
            },
            None,
            Rkn179SignerEvidenceMode::PseudonymousOfficialRoleId,
        )
    }
    pub(super) async fn create<S: PiiVaultStore>(
        &self,
        store: &Arc<S>,
        cas: Arc<dyn FileCustodyPort>,
        org: &OrgId,
    ) -> Res {
        let service = self.service(store, cas);
        for (id, created, until) in [
            (SUBJECT, "2026-12-31", "2031-12-31"),
            (HISTORIC, "2015-12-31", "2020-12-31"),
        ] {
            service
                .create_subject(CreateSubjectInput {
                    org_id: org.clone(),
                    subject_id: id.into(),
                    party_id: None,
                    subject_category: SubjectCategory::GphContractor,
                    max_retention_basis: RetentionBasis::Fz402Nk5y,
                    effective_retain_until: Some(until.into()),
                    active_statutory_hold: false,
                    litigation_hold: false,
                    core_pii_json: Zeroizing::new(br#"{"fio":"test"}"#.to_vec()),
                    operational_pii_json: Zeroizing::new(br#"{"phone":"test"}"#.to_vec()),
                    blind_index_fields: vec![],
                    kek_version: 1,
                    active_index_keys: vec![(1, Zeroizing::new([1; 32]))],
                    created_at_ms: seconds(created)? * 1000,
                    creation_date_utc: created.into(),
                })
                .await?;
        }
        service
            .register_hold(&RetentionHoldRecord {
                id: DISPUTE.into(),
                org_id: org.to_string(),
                subject_id: HISTORIC.into(),
                hold_basis: HoldBasis::LitigationHold,
                hold_ref_id: OLD_DOC.into(),
                retain_years_after_release: 0,
                opened_at: seconds("2016-01-01")? * 1000,
                released_at: None,
                released_by_actor_id: None,
            })
            .await?;
        Ok(())
    }

    pub(super) async fn expire<S: PiiVaultStore>(
        &self,
        store: &Arc<S>,
        cas: Arc<dyn FileCustodyPort>,
        org: &OrgId,
    ) -> Res<SignedWormActHistory> {
        let svc = self.service(store, cas);
        let (subject, keys, ciphers, holds) =
            store.load_subject_state(org.as_str(), SUBJECT).await?;
        assert_eq!(
            subject.effective_retain_until.as_deref(),
            Some("2032-12-31")
        );
        assert!(subject.active_statutory_hold);
        assert_eq!((keys.len(), ciphers.len(), holds.len()), (2, 2, 2));
        assert!(
            keys.iter()
                .all(|k| k.active && k.wrapped_dek_blob.is_some())
        );
        assert!(ciphers.iter().all(|c| c.ciphertext_blob.is_some()));
        // Check the open event holds in isolation, beyond the finite deadline.
        // This eligibility probe is read-only and precedes opening litigation.
        let locked = retention::check_full_shred_eligibility(&subject, holds.len(), "2033-01-01")
            .err()
            .ok_or("unresolved asset and loss")?
            .to_problem_details();
        assert_eq!((locked.status, locked.code.as_str()), (423, LOCKED));
        let lawsuit = "hld_01J00000000000000000000011";
        let contested = svc
            .register_hold(&RetentionHoldRecord {
                id: lawsuit.into(),
                org_id: org.to_string(),
                subject_id: SUBJECT.into(),
                hold_basis: HoldBasis::LitigationHold,
                hold_ref_id: DOC.into(),
                retain_years_after_release: 0,
                opened_at: seconds("2027-01-01")? * 1000,
                released_at: None,
                released_by_actor_id: None,
            })
            .await?;
        assert!(contested.litigation_hold);
        let officer = ActorId::from_parts(1000, 0, 2);
        let key = SigningKey::from_bytes(&[17; 32]);
        let vk = key.verifying_key();
        let signers = |id: &str| vec![Rkn179Signer::from_verifying_key(id, None, "Officer", &vk)];
        let mandate = ScheduledRetentionMandate::issue_signed(
            "mnd_01J00000000000000000000011",
            org.clone(),
            officer.clone(),
            seconds("2016-01-01")?,
            seconds("2051-01-01")?,
            &key,
        )?;
        let sweep = async |day: &str| -> Res<_> {
            Ok(run_expiry_sweep_for_org(
                store.as_ref(),
                &svc,
                &mandate,
                &vk,
                &signers(officer.as_str()),
                seconds(day)?,
            )
            .await?)
        };
        let old = auth(org, "2017-02-01")?;
        let opt = svc
            .withdraw_consent(
                &old,
                HISTORIC,
                signers(&old.actor_id),
                "cmd_01J00000000000000000000013",
                None,
            )
            .await?;
        assert_eq!(opt.act.destroyed_slot, DestructionSlot::OptOperationalDek);
        assert_eq!(opt.subject.vault_status, VaultStatus::RestrictedLegalHold);
        assert_eq!(
            opt.subject.effective_retain_until.as_deref(),
            Some("2021-12-31")
        );
        assert_eq!(sweep("2022-01-01").await?.0.candidates_inspected, 0);
        let past = svc
            .release_hold(&auth(org, "2023-01-02")?, HISTORIC, DISPUTE)
            .await?;
        assert_eq!(past.effective_retain_until.as_deref(), Some("2024-01-01"));
        assert!(!past.litigation_hold);
        assert_eq!(sweep("2024-01-01").await?.0.candidates_inspected, 0);
        let (report, mut outcomes) = sweep("2024-01-02").await?;
        assert_eq!(report.shredded_subject_ids, [HISTORIC]);
        assert_eq!(outcomes.len(), 1);
        let full = outcomes.pop().ok_or("no act")?;
        assert_eq!(full.act.destroyed_slot, DestructionSlot::AllSubjectKeys);
        assert_eq!(sweep("2024-01-03").await?.0.candidates_inspected, 0);
        let actor = auth(org, "2027-02-01")?;
        let withdrawal = svc
            .withdraw_consent(
                &actor,
                SUBJECT,
                signers(&actor.actor_id),
                "cmd_01J00000000000000000000011",
                None,
            )
            .await?;
        assert_eq!(
            withdrawal.act.destroyed_slot,
            DestructionSlot::OptOperationalDek
        );
        let (subject, keys, slots, _) = store.load_subject_state(org.as_str(), SUBJECT).await?;
        assert_eq!(subject.vault_status, VaultStatus::RestrictedLegalHold);
        assert_eq!((keys.len(), slots.len()), (2, 2));
        for k in keys {
            let live = k.key_slot == KeySlot::CoreStatutoryDek;
            assert_eq!((k.active, k.wrapped_dek_blob.is_some()), (live, live));
        }
        for c in slots {
            let live = c.cipher_slot == CipherSlot::CorePii;
            assert_eq!(
                (c.nonce_24b.is_some(), c.ciphertext_blob.is_some()),
                (live, live)
            );
            if live {
                assert_eq!(
                    c.ciphertext_blob,
                    ciphers
                        .iter()
                        .find(|r| r.id == c.id)
                        .ok_or("lost core")?
                        .ciphertext_blob
                );
            }
        }
        for (doc, basis, rule, years, day, last, deadline, open) in [
            (
                ASSET,
                HoldBasis::FixedAsset5yPostExit,
                RetentionRule::Fa5yPostExit,
                5,
                "2029-01-01",
                "2034-12-31",
                "2035-01-01",
                true,
            ),
            (
                LOSS,
                HoldBasis::Nk283LossCarryforward,
                RetentionRule::LossCarry15y,
                15,
                "2032-02-29",
                "2047-12-31",
                "2048-01-01",
                false,
            ),
        ] {
            let h = holds.iter().find(|h| h.hold_ref_id == doc).ok_or("hold")?;
            assert_eq!(
                (h.hold_basis, h.retain_years_after_release, h.released_at),
                (basis, years, None)
            );
            let s = svc.release_hold(&auth(org, day)?, SUBJECT, &h.id).await?;
            // The archive stores inclusive year ends. The vault computes its
            // own conservative January boundary from the recorded release.
            let (_, _, _, history) = store.load_subject_state(org.as_str(), SUBJECT).await?;
            let released = history
                .iter()
                .find(|r| r.id == h.id)
                .and_then(|r| r.released_at)
                .ok_or("lost event")?;
            assert_eq!(released, seconds(day)? * 1000);
            let period = BusinessDate::parse("2026-12-31")?;
            assert_eq!(rule.horizon(period, None)?, None);
            assert_eq!(
                rule.horizon(period, Some(BusinessDate::from_utc_ms(released)?))?,
                Some(BusinessDate::parse(last)?)
            );
            assert_eq!(s.effective_retain_until.as_deref(), Some(deadline));
            assert_eq!(s.active_statutory_hold, open);
            assert!(s.litigation_hold);
        }
        let contested = auth(org, "2048-01-02")?;
        let error = svc
            .shred_subject_all_keys(
                &contested,
                SUBJECT,
                DestructionReasonCode::RetentionExpired,
                signers(&contested.actor_id),
                "cmd_01J00000000000000000000012",
                None,
            )
            .await
            .err()
            .ok_or("litigation bypass")?
            .to_problem_details();
        assert_eq!((error.status, error.code.as_str()), (423, LOCKED));
        assert_eq!(sweep("2048-01-02").await?.0.candidates_inspected, 0);
        let released = svc.release_hold(&contested, SUBJECT, lawsuit).await?;
        assert!(!released.litigation_hold && !released.active_statutory_hold);
        assert_eq!(
            released.effective_retain_until.as_deref(),
            Some("2049-01-01")
        );
        assert_eq!(sweep("2049-01-01").await?.0.candidates_inspected, 0);
        assert_eq!(
            store
                .list_committed_destruction_acts(org.as_str())
                .await?
                .len(),
            3
        );
        terminal(store.as_ref(), org).await?;
        let history = [opt, full, withdrawal].map(|out| {
            (
                out.act,
                out.evidence
                    .map(|e| e.journal_extract_jcs)
                    .unwrap_or_default(),
            )
        });
        Ok(SignedWormActHistory::build_signed(
            seconds("2049-01-03")? * 1000,
            &history,
            &key,
        )?)
    }
}

pub(super) async fn terminal(store: &impl PiiVaultStore<aifina_org::pii_vault::Ru152FzProfile>, org: &OrgId) -> Res {
    let (subject, keys, slots, _) = store.load_subject_state(org.as_str(), SUBJECT).await?;
    assert_eq!(subject.vault_status, VaultStatus::RestrictedLegalHold);
    assert_eq!(keys.iter().filter(|k| k.active).count(), 1);
    assert_eq!(
        slots.iter().filter(|c| c.ciphertext_blob.is_some()).count(),
        1
    );
    let (subject, keys, slots, _) = store.load_subject_state(org.as_str(), HISTORIC).await?;
    assert_eq!(subject.vault_status, VaultStatus::CryptoShredded);
    assert_eq!((keys.len(), slots.len()), (2, 2));
    assert!(
        keys.iter()
            .all(|k| !k.active && k.wrapped_dek_blob.is_none())
    );
    assert!(
        slots
            .iter()
            .all(|c| c.nonce_24b.is_none() && c.ciphertext_blob.is_none())
    );
    Ok(())
}

pub(super) fn revision(current: &serde_json::Value) -> Res {
    use aifina_docs::archive::worm_custody_service::{CustodyMutation, guard_mutation};
    assert_eq!(*current, manifest(DOC));
    let end = BusinessDate::parse(current["retainUntil"].as_str().ok_or("deadline")?)?;
    let e = guard_mutation(
        CustodyMutation::RestoreRevision,
        Some(end),
        BusinessDate::parse("2032-12-31")?,
    )
    .err()
    .ok_or("revision")?;
    assert_eq!((e.status, e.code.as_str()), (423, LOCKED));
    Ok(())
}
