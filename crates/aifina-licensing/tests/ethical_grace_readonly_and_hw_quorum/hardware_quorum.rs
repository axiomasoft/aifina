use super::*;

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
            assert_eq!(problem.code, "axioma.license.clock_rollback_detected");
        }
        ClockGuardVerdict::Valid { .. } => return Err("600s rollback must trigger 403".to_owned()),
    }

    Ok(())
}
