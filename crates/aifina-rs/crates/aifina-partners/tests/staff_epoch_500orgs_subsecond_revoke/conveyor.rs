use super::*;

#[test]
fn conveyor_lane_isolation_and_ed25519_assertion_45s_cap() -> Result<(), String> {
    // Lane isolation checks
    assert!(
        ConveyorRole::BankOperator
            .authorize_action(ConveyorAction::PreparePaymentDraft)
            .is_ok()
    );
    assert!(matches!(
        ConveyorRole::BankOperator.authorize_action(ConveyorAction::SignSendBankPayment),
        Err(PartnerError::LanePermissionDenied(_))
    ));
    assert!(matches!(
        ConveyorRole::BankOperator.authorize_action(ConveyorAction::ReadSensitivePayroll),
        Err(PartnerError::LanePermissionDenied(_))
    ));
    assert!(matches!(
        ConveyorRole::BankOperator.authorize_action(ConveyorAction::ClosePeriod),
        Err(PartnerError::LanePermissionDenied(_))
    ));
    assert!(matches!(
        ConveyorRole::PrimaryDocsOperator.authorize_action(ConveyorAction::ReopenClosedPeriod),
        Err(PartnerError::LanePermissionDenied(_))
    ));
    assert!(ConveyorRole::PayrollSpecialist.requires_audit_read_obligation());
    assert!(ConveyorRole::PayrollSpecialist.can_read_sensitive_payroll());
    assert!(ConveyorRole::LeadAccountant.can_close_period());

    // Ed25519 JCS assertion with TTL <= 45s & unknown keyId fail-closed
    let sk = SigningKey::from_bytes(&[0x33u8; 32]);
    let signer = PartnerAssertionSigner::new("prt-key-2026-q4", sk).map_err(|e| e.to_string())?;
    let mut verifier = PartnerAssertionVerifier::new();
    verifier.register_key("prt-key-2026-q4", signer.verifying_key());

    let ok_payload = PartnerContextAssertion {
        partner_firm_id: "prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        staff_id: "pst_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
        staff_identity_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W2".to_owned(),
        staff_epoch: 1,
        assignment_epoch: 1,
        engagement_epoch: 1,
        target_org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W3".to_owned(),
        lane_role: ConveyorRole::PrimaryDocsOperator,
        mchd_guid: Some("mchd-003-guid-1".to_owned()),
        issued_at: 1_700_000_000,
        expires_at: 1_700_000_000 + MAX_ASSERTION_TTL_SECS,
    };
    let signed = signer.sign(ok_payload.clone()).map_err(|e| e.to_string())?;
    assert!(verifier.verify(&signed, 1_700_000_010).is_ok());

    // TTL = 46s rejected
    let mut over_ttl = ok_payload;
    over_ttl.expires_at += 1;
    assert!(matches!(
        signer.sign(over_ttl),
        Err(PartnerError::InvalidAssertion(_))
    ));

    // Unknown keyId fails closed
    let empty_verifier = PartnerAssertionVerifier::new();
    assert!(matches!(
        empty_verifier.verify(&signed, 1_700_000_010),
        Err(PartnerError::InvalidAssertion(_))
    ));

    let _unused: (BTreeMap<String, i64>, HashMap<String, i64>) = Default::default();
    Ok(())
}
