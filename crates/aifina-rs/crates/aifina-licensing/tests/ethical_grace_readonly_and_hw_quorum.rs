//! §4.2, §4.3, §4.4: `INV-BILL-2` ethical degradation lifecycle (`ACTIVE -> GRACE_FULL ->
//! LEGACY_STATUTORY_COMPLETION -> EXPIRED_READ_EXPORT_ONLY`), `3-of-5` HW quorum + Shamir over
//! `GF(2^256 + 297)`, `MonotonicClockGuard` (`300s` vs `301s`/`600s`), `Plane C` slot gating
//! (`exempts_super_admin = false`), `INV-REGC-9`, and `proptest` invariants.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use aifina_licensing::{
    AXLIC_SCHEMA_JSON, CANONICAL_HW_TRAITS, ClockAnchorCheckInput, ClockGuardVerdict,
    CreditBudgetInvariant, EntitlementEvaluationInput, EntitlementStateMachine, HwBindingV1,
    HwQuorumVerdict, HwTraitKind, MonotonicClockGuard, OperationLicenseClass, OrgQuotaCandidate,
    PlaneAState, TrustedKeyRing, axlic_issuer::sign_payload_value_as_axlic,
    compute_hw_trait_digest, compute_operation_key_uuidv5, decode_ed25519_verifying_key_b64,
    parse_iso_utc_epoch_secs, reconstruct_secret_3_of_5, select_active_orgs_under_quota,
    split_secret_3_of_5_deterministic, verify_hw_quorum,
};
use aifina_ports::EntitlementMode;
use ed25519_dalek::SigningKey;
use proptest::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const TEST_KEY_ID: &str = "axioma-lic-ed25519-2026-q4";
const TEST_PUBKEY_B64: &str = "F9Hg7VbhXvAxW3kvhHR79vCTn16ZQqgtNS7CN2biCnE=";
const TEST_SEED_UTF8: &[u8] = b"axioma-lic-ed25519-2026-q4-test-seed-v1";

fn test_signing_key() -> SigningKey {
    let digest = Sha256::digest(TEST_SEED_UTF8);
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&digest);
    SigningKey::from_bytes(&seed)
}

fn test_key_ring() -> Result<TrustedKeyRing, String> {
    let mut ring = TrustedKeyRing::empty();
    ring.insert(
        TEST_KEY_ID,
        decode_ed25519_verifying_key_b64(TEST_PUBKEY_B64).map_err(|e| e.to_string())?,
    );
    Ok(ring)
}

fn build_signed_payload(
    grace_days: u32,
    expires_at: &str,
    paid_through_period: Option<&str>,
    updates_until: &str,
    active_slots: &[&str],
) -> Result<aifina_licensing::VerifiedAxlicEnvelope, String> {
    let schema: Value = serde_json::from_str(AXLIC_SCHEMA_JSON).map_err(|e| e.to_string())?;
    let mut payload = schema["examples"][0]["payload"].clone();
    payload["planeAInstance"]["graceDays"] = json!(grace_days);
    payload["planeAInstance"]["expiresAt"] = json!(expires_at);
    payload["planeAInstance"]["paidThroughPeriod"] = match paid_through_period {
        Some(p) => json!(p),
        None => Value::Null,
    };
    payload["planeBRegcontent"]["updatesUntil"] = json!(updates_until);
    payload["planeCTariffler"]["activeSlots"] = json!(active_slots);
    let ring = test_key_ring()?;
    let sk = test_signing_key();
    sign_payload_value_as_axlic(TEST_KEY_ID, &sk, &payload, &ring).map_err(|e| e.to_string())
}

fn eval_at(
    payload: &aifina_licensing::EnvelopePayloadV1,
    now_secs: i64,
    all_paid_periods_closed: bool,
) -> Result<aifina_licensing::EntitlementEvaluationResult, String> {
    EntitlementStateMachine::evaluate_state(&EntitlementEvaluationInput {
        payload,
        now_secs,
        expected_instance_id: None,
        local_hw_traits: None,
        clock_input: ClockAnchorCheckInput {
            os_now_epoch_secs: now_secs,
            stored_hwm_epoch_secs: payload
                .plane_a_instance
                .monotonic_clock_anchor_epoch_sec
                .min(now_secs),
            signed_receipt_utc_secs: None,
            journal_max_posted_secs: None,
            lic_state_updated_secs: None,
            envelope_clock_anchor_secs: None,
            monotonic_timer_sample: None,
            persisted_tamper_detected: false,
        },
        persisted_conflict_quarantine: false,
        over_quota_demoted: false,
        all_paid_periods_closed,
    })
    .map_err(|e| e.to_string())
}

#[test]
fn inv_bill_2_lifecycle_grace_14_legacy_and_expired_read_export() -> Result<(), String> {
    let expires_at = "2026-11-30T23:59:59Z";
    let exp_secs = parse_iso_utc_epoch_secs(expires_at).map_err(|e| e.to_string())?;
    let env = build_signed_payload(
        14,
        expires_at,
        Some("2026-11"),
        "2026-11-30T23:59:59Z",
        &["app:accounting"],
    )?;

    // Day 13 past expiry -> GRACE_FULL: UPD & MonthCloseDAG succeed!
    let day13 = exp_secs + 13 * 86_400;
    let st_grace = eval_at(&env.envelope.payload, day13, false)?;
    assert_eq!(st_grace.mode, EntitlementMode::GraceFull);
    assert_eq!(st_grace.plane_a_state, PlaneAState::Grace);
    EntitlementStateMachine::check_operation_admission(
        &st_grace,
        OperationLicenseClass::StandardCommercialMutation,
        Some("2026-12"),
        false,
        None,
        0,
    )
    .map_err(|e| e.to_string())?;
    EntitlementStateMachine::check_operation_admission(
        &st_grace,
        OperationLicenseClass::StatutoryCompletion { slot_hint: None },
        Some("2026-11"),
        false,
        None,
        0,
    )
    .map_err(|e| e.to_string())?;

    // Day 15 past expiry with unclosed paid period 2026-11 -> LEGACY_STATUTORY_COMPLETION
    let day15 = exp_secs + 15 * 86_400;
    let st_legacy = eval_at(&env.envelope.payload, day15, false)?;
    assert_eq!(st_legacy.mode, EntitlementMode::LegacyStatutoryCompletion);
    // Close / storno in paid period <= 2026-11 succeeds:
    EntitlementStateMachine::check_operation_admission(
        &st_legacy,
        OperationLicenseClass::StatutoryCompletion { slot_hint: None },
        Some("2026-11"),
        false,
        None,
        0,
    )
    .map_err(|e| e.to_string())?;
    // New primary operational doc in unpaid period -> 402 aifina.license.read_only_grace_expired:
    let err_primary = EntitlementStateMachine::check_operation_admission(
        &st_legacy,
        OperationLicenseClass::StandardCommercialMutation,
        Some("2026-12"),
        false,
        None,
        0,
    )
    .err()
    .ok_or_else(|| "new primary doc in LEGACY_STATUTORY_COMPLETION must return 402".to_owned())?;
    assert_eq!(err_primary.status, 402);
    assert_eq!(err_primary.code, "aifina.license.read_only_grace_expired");

    // Day 15 with paid periods closed -> EXPIRED_READ_EXPORT_ONLY:
    let st_expired = eval_at(&env.envelope.payload, day15, true)?;
    assert_eq!(st_expired.mode, EntitlementMode::ExpiredReadExportOnly);
    let err_write = EntitlementStateMachine::check_operation_admission(
        &st_expired,
        OperationLicenseClass::StandardCommercialMutation,
        Some("2026-12"),
        false,
        None,
        0,
    )
    .err()
    .ok_or_else(|| "new entry in EXPIRED_READ_EXPORT_ONLY must return 402".to_owned())?;
    assert_eq!(err_write.status, 402);
    assert_eq!(err_write.code, "aifina.license.read_only_grace_expired");

    // OSV / BFO PDF/A / full archive export ALWAYS remain allowed (`200 OK`, INV-BILL-2)!
    EntitlementStateMachine::check_operation_admission(
        &st_expired,
        OperationLicenseClass::ReadOrExport,
        None,
        false,
        None,
        0,
    )
    .map_err(|e| e.to_string())?;

    Ok(())
}

#[test]
fn hw_quorum_3_of_5_shamir_gf256_297_and_clock_rollback() -> Result<(), String> {
    let salt_hex = "9f86d081884c7d659a2feaa0c55ad015";
    let base_traits = BTreeMap::from([
        (HwTraitKind::OsMachineId, "mach-001".to_owned()),
        (HwTraitKind::SmbiosUuid, "smbios-002".to_owned()),
        (HwTraitKind::CpuTopology, "epyc-64c".to_owned()),
        (HwTraitKind::BootVolumeUuid, "nvme-boot-004".to_owned()),
        (HwTraitKind::PrimaryNicPcie, "eth0-pcie-005".to_owned()),
    ]);
    let mut digests = Vec::new();
    for kind in CANONICAL_HW_TRAITS {
        digests.push(
            compute_hw_trait_digest(salt_hex, kind, &base_traits[&kind])
                .map_err(|e| e.to_string())?,
        );
    }
    let binding = HwBindingV1 {
        install_salt_hex: salt_hex.to_owned(),
        threshold_k: 3,
        total_n: 5,
        trait_digests: digests,
    };

    // Replace 2 of 5 (primary_nic_pcie + boot_volume_uuid) -> Valid (3/5 matched)
    let mut replaced_2 = base_traits.clone();
    replaced_2.insert(HwTraitKind::PrimaryNicPcie, "eth0-new".to_owned());
    replaced_2.insert(HwTraitKind::BootVolumeUuid, "nvme-new".to_owned());
    match verify_hw_quorum(&binding, "inst_01JEC9Q7K1M4N8P2R6S9T3V5WX", 5, &replaced_2)
        .map_err(|e| e.to_string())?
    {
        HwQuorumVerdict::Valid { matched_count, .. } => assert_eq!(matched_count, 3),
        HwQuorumVerdict::Drift { .. } => return Err("3/5 match must stay Valid".to_owned()),
    }

    // Replace 3 of 5 -> Drift (`HW_DRIFT` + `HwRebindRequest`)
    let mut replaced_3 = replaced_2;
    replaced_3.insert(HwTraitKind::CpuTopology, "xeon-other".to_owned());
    match verify_hw_quorum(&binding, "inst_01JEC9Q7K1M4N8P2R6S9T3V5WX", 5, &replaced_3)
        .map_err(|e| e.to_string())?
    {
        HwQuorumVerdict::Drift {
            matched_count,
            rebind_request,
            ..
        } => {
            assert_eq!(matched_count, 2);
            assert_eq!(rebind_request.reason, "HW_DRIFT");
            assert_eq!(rebind_request.last_accepted_envelope_seq, 5);
        }
        HwQuorumVerdict::Valid { .. } => return Err("2/5 match must trigger HW_DRIFT".to_owned()),
    }

    // Shamir 3-of-5 over GF(2^256 + 297): all 10 triples recover secret; 2 shares or duplicate index fail!
    let secret = [0xABu8; 32];
    let shares = split_secret_3_of_5_deterministic(&secret, [0x77u8; 32]);
    for i in 0..5 {
        for j in (i + 1)..5 {
            for k in (j + 1)..5 {
                let rec = reconstruct_secret_3_of_5(&[
                    shares[i].clone(),
                    shares[j].clone(),
                    shares[k].clone(),
                ])
                .map_err(|e| e.to_string())?;
                assert_eq!(*rec, secret);
            }
        }
    }
    assert!(reconstruct_secret_3_of_5(&[shares[0].clone(), shares[1].clone()]).is_err());
    assert!(
        reconstruct_secret_3_of_5(&[shares[0].clone(), shares[0].clone(), shares[2].clone()])
            .is_err()
    );

    // MonotonicClockGuard: 300s rollback permitted; 301s & 600s rollback -> 403 TAMPER_FAIL_CLOSED
    let hwm = 1_800_000_000;
    assert!(matches!(
        MonotonicClockGuard::evaluate(&ClockAnchorCheckInput {
            os_now_epoch_secs: hwm - 300,
            stored_hwm_epoch_secs: hwm,
            signed_receipt_utc_secs: None,
            journal_max_posted_secs: None,
            lic_state_updated_secs: None,
            envelope_clock_anchor_secs: None,
            monotonic_timer_sample: None,
            persisted_tamper_detected: false,
        }),
        ClockGuardVerdict::Valid { new_hwm_epoch_secs, .. } if new_hwm_epoch_secs == hwm
    ));
    match MonotonicClockGuard::evaluate(&ClockAnchorCheckInput {
        os_now_epoch_secs: hwm - 600,
        stored_hwm_epoch_secs: hwm,
        signed_receipt_utc_secs: None,
        journal_max_posted_secs: None,
        lic_state_updated_secs: None,
        envelope_clock_anchor_secs: None,
        monotonic_timer_sample: None,
        persisted_tamper_detected: false,
    }) {
        ClockGuardVerdict::TamperRollbackDetected { problem, .. } => {
            assert_eq!(problem.status, 403);
            assert_eq!(problem.code, "aifina.license.clock_rollback_detected");
        }
        ClockGuardVerdict::Valid { .. } => return Err("600s rollback must trigger 403".to_owned()),
    }

    Ok(())
}

#[test]
fn plane_c_slot_gating_owner_and_plane_b_inv_regc_9_and_quota_rank() -> Result<(), String> {
    let env = build_signed_payload(
        14,
        "2027-12-03T23:59:59Z",
        Some("2027-12"),
        "2026-10-01T00:00:00Z", // Plane B expired!
        &["app:accounting"],    // Missing conf:construction!
    )?;
    let now_secs = parse_iso_utc_epoch_secs("2026-12-05T12:00:00Z").map_err(|e| e.to_string())?;
    let st = eval_at(&env.envelope.payload, now_secs, false)?;
    assert_eq!(st.mode, EntitlementMode::Active);

    // Owner/CEO without conf:construction -> 402 aifina.license.slot_not_entitled (exempts_super_admin=false)
    let slot_err = EntitlementStateMachine::check_operation_admission(
        &st,
        OperationLicenseClass::SlotScopedMutation {
            required_slot: "conf:construction",
        },
        None,
        false,
        None,
        0,
    )
    .err()
    .ok_or_else(|| "missing conf:construction must return 402".to_owned())?;
    assert_eq!(slot_err.status, 402);
    assert_eq!(slot_err.code, "aifina.license.slot_not_entitled");

    // INV-REGC-9: installed .atcp tax calculation succeeds with expired Plane B!
    EntitlementStateMachine::check_operation_admission(
        &st,
        OperationLicenseClass::InstalledPackTaxCalculation,
        None,
        false,
        None,
        0,
    )
    .map_err(|e| e.to_string())?;
    // Downloading new .atcp pack after Plane B updatesUntil fails 402:
    let dl_err = EntitlementStateMachine::check_operation_admission(
        &st,
        OperationLicenseClass::PlaneBCloudDownloadOrTks,
        None,
        false,
        Some(now_secs),
        0,
    )
    .err()
    .ok_or_else(|| "downloading new pack with expired Plane B must return 402".to_owned())?;
    assert_eq!(dl_err.status, 402);

    // Deterministic maxActiveOrgs ranking preserves orgs with open close_run:
    let (active, over) = select_active_orgs_under_quota(
        &[
            OrgQuotaCandidate {
                org_id: "org_a".to_owned(),
                quota_rank: 100,
                created_at_secs: 10,
                has_open_close_run: true,
            },
            OrgQuotaCandidate {
                org_id: "org_b".to_owned(),
                quota_rank: 1,
                created_at_secs: 20,
                has_open_close_run: false,
            },
        ],
        1,
    );
    assert_eq!(active, BTreeSet::from(["org_a".to_owned()]));
    assert_eq!(over, BTreeSet::from(["org_b".to_owned()]));

    // ControLLM UUIDv5 & budget invariant checks
    let k1 = compute_operation_key_uuidv5("plan_01J", "step_1");
    let k2 = compute_operation_key_uuidv5("plan_01J", "step_1");
    assert_eq!(k1, k2);
    assert_ne!(k1, compute_operation_key_uuidv5("plan_01J", "step_2"));
    CreditBudgetInvariant {
        limit_minor: 1000,
        reserved_minor: 400,
        spent_minor: 600,
    }
    .verify()
    .map_err(|e| e.to_string())?;
    assert!(
        CreditBudgetInvariant {
            limit_minor: 1000,
            reserved_minor: 401,
            spent_minor: 600,
        }
        .verify()
        .is_err()
    );

    Ok(())
}

proptest! {
    #[test]
    fn prop_inv_bill_2_read_export_never_blocked_and_clock_guard_boundary(
        grace_days in 14u32..=30u32,
        offset_days in -5i64..=45i64,
        rollback_secs in 0i64..=600i64,
        secret in any::<[u8; 32]>(),
    ) {
        let expires_at = "2026-11-30T23:59:59Z";
        let exp_secs = parse_iso_utc_epoch_secs(expires_at).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let env = build_signed_payload(
            grace_days,
            expires_at,
            Some("2026-11"),
            expires_at,
            &["app:accounting"],
        ).map_err(TestCaseError::fail)?;
        let now_secs = exp_secs + offset_days * 86_400;
        let eval = eval_at(&env.envelope.payload, now_secs, true).map_err(TestCaseError::fail)?;
        prop_assert!(
            EntitlementStateMachine::check_operation_admission(
                &eval,
                OperationLicenseClass::ReadOrExport,
                None,
                false,
                None,
                0,
            ).is_ok()
        );

        let hwm = 1_800_000_000i64;
        let verdict = MonotonicClockGuard::evaluate(&ClockAnchorCheckInput {
            os_now_epoch_secs: hwm - rollback_secs,
            stored_hwm_epoch_secs: hwm,
            signed_receipt_utc_secs: None,
            journal_max_posted_secs: None,
            lic_state_updated_secs: None,
            envelope_clock_anchor_secs: None,
            monotonic_timer_sample: None,
            persisted_tamper_detected: false,
        });
        if rollback_secs <= 300 {
            prop_assert!(
                matches!(verdict, ClockGuardVerdict::Valid { .. }),
                "expected Valid clock verdict for rollback {rollback_secs}s"
            );
        } else {
            prop_assert!(
                matches!(verdict, ClockGuardVerdict::TamperRollbackDetected { .. }),
                "expected TamperRollbackDetected for rollback {rollback_secs}s"
            );
        }

        let shares = split_secret_3_of_5_deterministic(&secret, [0x19u8; 32]);
        let rec = reconstruct_secret_3_of_5(&[
            shares[0].clone(),
            shares[2].clone(),
            shares[4].clone(),
        ]).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(*rec, secret);
    }
}
