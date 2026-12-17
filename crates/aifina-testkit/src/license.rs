//! Signed test entitlement for real native hosts.
/// Publisher key shared by the test signer and host verifier.
pub fn test_signing_key() -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(b"axioma-lic-ed25519-2026-q4-test1")
}

/// Install the public verification key in the test store.
pub fn write_test_axlic_keys(
    app_dir: &std::path::Path,
) -> Result<ed25519_dalek::SigningKey, String> {
    use base64::Engine as _;
    let sk = test_signing_key();
    let pub_b64 = base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_bytes());
    let json_str = serde_json::json!({
        "keys": {
            "axioma-lic-ed25519-2026-q4": pub_b64
        }
    })
    .to_string();
    std::fs::write(app_dir.join("axlic-verifying-keys.json"), json_str)
        .map_err(|e| e.to_string())?;
    Ok(sk)
}

/// Sign a test accounting entitlement.
pub fn signed_license(sk: &ed25519_dalek::SigningKey) -> Result<String, String> {
    signed_license_until(sk, 1, "2029-12-31T23:59:59Z")
}
/// Sign a chosen sequence and regulatory update cutoff with the test publisher's real key.
pub fn signed_license_until(
    sk: &ed25519_dalek::SigningKey,
    seq: i64,
    cutoff: &str,
) -> Result<String, String> {
    signed_license_for_account(sk, "ten_01J9Z8K4M2N6P8Q0R2S4T6V8W0", seq, cutoff)
}

/// Sign an activation payload for a specific tenant in a routed host.
pub fn signed_license_for_account(
    sk: &ed25519_dalek::SigningKey,
    account_id: &str,
    seq: i64,
    cutoff: &str,
) -> Result<String, String> {
    signed_license_for_slots(
        sk,
        account_id,
        seq,
        cutoff,
        &["app:accounting", "addon:ai_autopilot", "conf:payroll_zup"],
        10,
    )
}

/// Issue the signed account envelope with the scenario's exact configuration slots.
pub fn signed_license_for_slots(
    sk: &ed25519_dalek::SigningKey,
    account_id: &str,
    seq: i64,
    cutoff: &str,
    slots: &[&str],
    seats: u32,
) -> Result<String, String> {
    use base64::Engine as _;
    use ed25519_dalek::Signer as _;
    let payload = serde_json::json!({
        "schema": "axioma.entitlement.envelope.v1.1",
        "productCode": "aifina",
        "envelopeId": "env_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
        "envelopeSeq": seq,
        "accountId": account_id,
        "issuedAt": "2026-01-01T00:00:00Z",
        "planeAInstance": {
            "contour": "smb_team",
            "instanceId": null,
            "leaseMode": "perpetual",
            "expiresAt": null,
            "paidThroughPeriod": "2027-12",
            "graceDays": 14,
            "warnBeforeDays": 14,
            "monotonicClockAnchorEpochSec": 1_700_000_000i64,
            "hwBinding": null
        },
        "planeBRegcontent": {
            "channels": ["stable"],
            "updatesUntil": cutoff,
            "lawWatchDeltasEnabled": true,
            "tksSubmissionProvider": "astral_oem_primary",
            "tksSubmissionOrgsQuota": 10,
            "stalePackReadWriteAllowed": true
        },
        "planeCTariffler": {
            "assignmentRevisionId": "trf_rev_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
            "tarifflerPolicyEpoch": 1,
            "fundingMode": "direct",
            "activeSlots": slots,
            "airgapLocalAiEd25519Pub": null,
            "quotas": {
                "maxActiveOrgs": 10,
                "maxConcurrentSeats": seats,
                "maxStorageBytes": "10737418240",
                "monthlyAiCreditsMinor": "500000"
            }
        }
    });
    let p_bytes = aifina_core::canonicalize_jcs_bytes(&payload).map_err(|e| e.to_string())?;
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sk.sign(&p_bytes).to_bytes());
    let env_json = serde_json::json!({
        "envelope": {
            "envelopeVersion": 1,
            "keyId": "axioma-lic-ed25519-2026-q4",
            "payload": payload,
            "signatureEd25519": sig_b64
        }
    });
    let env_jcs = aifina_core::canonicalize_jcs_string(&env_json).map_err(|e| e.to_string())?;
    Ok(env_jcs)
}
