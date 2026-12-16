//! §4.1: Cryptographic verification of both `axioma-entitlement-envelope.v1.schema.json`
//! examples using test key `F9Hg7VbhXvAxW3kvhHR79vCTn16ZQqgtNS7CN2biCnE=` over RFC 8785 JCS,
//! 1-byte tamper rejection across all 3 planes, `envelopeSeq` anti-replay (`7 -> 8 -> 7` under
//! skewed wall-clock `issuedAt`), and `AxlicIssuerService` single-signer compilation.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use aifina_licensing::{
    AXLIC_SCHEMA_JSON, AxlicIssueParams, AxlicIssuerService, EnvelopeSeqOutcome, FundingMode,
    InstanceContour, LeaseMode, PlaneCQuotasV1, TarifflerSnapshotPayloadV1, TksSubmissionProvider,
    TrustedKeyRing, axlic_issuer::sign_payload_value_as_axlic, decode_ed25519_verifying_key_b64,
    evaluate_envelope_seq, parse_and_verify_axlic,
};
use ed25519_dalek::SigningKey;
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
    let vk = decode_ed25519_verifying_key_b64(TEST_PUBKEY_B64).map_err(|e| e.to_string())?;
    ring.insert(TEST_KEY_ID, vk);
    Ok(ring)
}

fn load_schema_examples() -> Result<Vec<Value>, String> {
    let schema: Value = serde_json::from_str(AXLIC_SCHEMA_JSON).map_err(|e| e.to_string())?;
    let examples = schema
        .get("examples")
        .and_then(Value::as_array)
        .ok_or_else(|| "schema missing examples array".to_owned())?;
    Ok(examples.clone())
}

#[test]
fn verifies_both_schema_examples_and_rejects_1byte_tamper_across_all_3_planes() -> Result<(), String>
{
    let ring = test_key_ring()?;
    let examples = load_schema_examples()?;
    assert_eq!(examples.len(), 2, "expected 2 canonical schema examples");

    let sk = test_signing_key();
    assert_eq!(
        &sk.verifying_key(),
        ring.get(TEST_KEY_ID)
            .ok_or_else(|| "missing test pubkey in ring".to_owned())?,
        "test seed SHA-256 must match F9Hg7VbhXvAxW3kvhHR79vCTn16ZQqgtNS7CN2biCnE="
    );

    // 1. Verify partner_b2b2c (envelopeSeq: 8, tarifflerPolicyEpoch: 12)
    //    and onprem_enterprise (envelopeSeq: 5, tarifflerPolicyEpoch: 4)
    let ex0_raw = aifina_core::canonicalize_jcs_string(&examples[0]).map_err(|e| e.to_string())?;
    let v0 = parse_and_verify_axlic(&ex0_raw, &ring, None).map_err(|e| e.to_string())?;
    assert_eq!(v0.envelope.payload.envelope_seq, 8);
    assert_eq!(
        v0.envelope.payload.plane_c_tariffler.tariffler_policy_epoch,
        12
    );

    let ex1_raw = aifina_core::canonicalize_jcs_string(&examples[1]).map_err(|e| e.to_string())?;
    let v1 = parse_and_verify_axlic(&ex1_raw, &ring, None).map_err(|e| e.to_string())?;
    assert_eq!(v1.envelope.payload.envelope_seq, 5);
    assert_eq!(
        v1.envelope.payload.plane_c_tariffler.tariffler_policy_epoch,
        4
    );

    // 2. 1-byte tamper in Plane C (`planeCTariffler.tarifflerPolicyEpoch`) -> 403 fail-closed
    let mut mut_c = examples[0].clone();
    mut_c["payload"]["planeCTariffler"]["tarifflerPolicyEpoch"] = json!(13);
    let raw_c = aifina_core::canonicalize_jcs_string(&mut_c).map_err(|e| e.to_string())?;
    let err_c = parse_and_verify_axlic(&raw_c, &ring, None)
        .err()
        .ok_or_else(|| "Plane C mutant must fail".to_owned())?;
    assert_eq!(err_c.status, 403);
    assert_eq!(err_c.code, "axioma.license.clock_rollback_detected");

    // 3. 1-byte tamper in Plane B (`planeBRegcontent.tksSubmissionOrgsQuota`) -> 403 fail-closed
    let mut mut_b = examples[0].clone();
    mut_b["payload"]["planeBRegcontent"]["tksSubmissionOrgsQuota"] = json!(501);
    let raw_b = aifina_core::canonicalize_jcs_string(&mut_b).map_err(|e| e.to_string())?;
    let err_b = parse_and_verify_axlic(&raw_b, &ring, None)
        .err()
        .ok_or_else(|| "Plane B mutant must fail".to_owned())?;
    assert_eq!(err_b.status, 403);
    assert_eq!(err_b.code, "axioma.license.clock_rollback_detected");

    // 4. 1-byte tamper in Plane A (`planeAInstance.expiresAt`) -> 403 fail-closed
    let mut mut_a = examples[0].clone();
    mut_a["payload"]["planeAInstance"]["expiresAt"] = json!("2027-12-03T23:59:58Z");
    let raw_a = aifina_core::canonicalize_jcs_string(&mut_a).map_err(|e| e.to_string())?;
    let err_a = parse_and_verify_axlic(&raw_a, &ring, None)
        .err()
        .ok_or_else(|| "Plane A mutant must fail".to_owned())?;
    assert_eq!(err_a.status, 403);
    assert_eq!(err_a.code, "axioma.license.clock_rollback_detected");

    Ok(())
}

#[test]
fn enforces_monotonic_envelope_seq_7_to_8_to_7_with_skewed_issued_at() -> Result<(), String> {
    let ring = test_key_ring()?;
    let sk = test_signing_key();
    let examples = load_schema_examples()?;
    let base_payload = examples[0]["payload"].clone();

    // Envelope seq 7 with artificially LATER issuedAt (`2026-12-10T18:00:00Z`)
    let mut p7 = base_payload.clone();
    p7["envelopeSeq"] = json!(7);
    p7["issuedAt"] = json!("2026-12-10T18:00:00Z");
    let env7 =
        sign_payload_value_as_axlic(TEST_KEY_ID, &sk, &p7, &ring).map_err(|e| e.to_string())?;

    // Envelope seq 8 with artificially EARLIER issuedAt (`2026-12-03T18:00:00Z`)
    let mut p8 = base_payload.clone();
    p8["envelopeSeq"] = json!(8);
    p8["issuedAt"] = json!("2026-12-03T18:00:00Z");
    let env8 =
        sign_payload_value_as_axlic(TEST_KEY_ID, &sk, &p8, &ring).map_err(|e| e.to_string())?;

    // Step 1: accept seq 7 (stored_seq = 0 -> 7)
    assert_eq!(
        evaluate_envelope_seq(
            0,
            None,
            env7.envelope.payload.envelope_seq,
            &env7.payload_sha256_hex
        ),
        EnvelopeSeqOutcome::AcceptedAdvance
    );
    let mut stored_seq = env7.envelope.payload.envelope_seq;
    let mut stored_sha = env7.payload_sha256_hex.clone();

    // Step 2: accept seq 8 even though issuedAt is older than seq 7
    assert_eq!(
        evaluate_envelope_seq(
            stored_seq,
            Some(&stored_sha),
            env8.envelope.payload.envelope_seq,
            &env8.payload_sha256_hex
        ),
        EnvelopeSeqOutcome::AcceptedAdvance
    );
    stored_seq = env8.envelope.payload.envelope_seq;
    stored_sha = env8.payload_sha256_hex.clone();

    // Step 3: replay seq 7 after seq 8 -> StaleRejected (409 STALE_ENVELOPE_SEQ, NOT tamper!)
    assert_eq!(
        evaluate_envelope_seq(
            stored_seq,
            Some(&stored_sha),
            env7.envelope.payload.envelope_seq,
            &env7.payload_sha256_hex
        ),
        EnvelopeSeqOutcome::StaleRejected {
            stored_seq: 8,
            incoming_seq: 7,
        }
    );

    // Step 4: idempotent repeat of seq 8 -> IdempotentNoop
    assert_eq!(
        evaluate_envelope_seq(
            stored_seq,
            Some(&stored_sha),
            env8.envelope.payload.envelope_seq,
            &env8.payload_sha256_hex
        ),
        EnvelopeSeqOutcome::IdempotentNoop
    );

    // Step 5: conflicting valid-signed seq 8 with modified payload -> ConflictQuarantine
    let mut p8_conflict = p8;
    p8_conflict["planeCTariffler"]["tarifflerPolicyEpoch"] = json!(99);
    let env8_conflict = sign_payload_value_as_axlic(TEST_KEY_ID, &sk, &p8_conflict, &ring)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        evaluate_envelope_seq(
            stored_seq,
            Some(&stored_sha),
            env8_conflict.envelope.payload.envelope_seq,
            &env8_conflict.payload_sha256_hex
        ),
        EnvelopeSeqOutcome::ConflictQuarantine
    );

    Ok(())
}

#[test]
fn axlic_issuer_service_verifies_tariffler_snapshot_and_signs_jcs() -> Result<(), String> {
    let trf_sk = SigningKey::from_bytes(&[0x44u8; 32]);
    let mut trf_ring = TrustedKeyRing::empty();
    trf_ring.insert("trf-snap-key-1", trf_sk.verifying_key());

    let cp_sk = test_signing_key();
    let issuer = AxlicIssuerService::new(TEST_KEY_ID, cp_sk, trf_ring);

    let snapshot = AxlicIssuerService::sign_tariffler_snapshot(
        "trf-snap-key-1",
        &trf_sk,
        TarifflerSnapshotPayloadV1 {
            schema: "entitlement.snapshot.v1".to_owned(),
            product_code: None,
            edition: None,
            account_id: "ten_01JEC9M4R8W2X7K5N3P6Q1V8YZ".to_owned(),
            assignment_revision_id: "trf_rev_01JEC9N8Z1A2B3C4D5E6F7G8H9".to_owned(),
            policy_epoch: 15,
            funding_mode: FundingMode::Direct,
            active_slots: BTreeSet::from([
                "app:accounting".to_owned(),
                "conf:construction".to_owned(),
            ]),
            slot_paid_through: Some(BTreeMap::from([(
                "conf:construction".to_owned(),
                "2027-12".to_owned(),
            )])),
            airgap_local_ai_ed25519_pub: None,
            quotas: PlaneCQuotasV1 {
                max_active_orgs: Some(5),
                max_concurrent_seats: Some(10),
                max_active_venues: None,
                max_storage_bytes: "10737418240".to_owned(),
                monthly_ai_credits_minor: "500000".to_owned(),
                extra_quotas: BTreeMap::new(),
            },
            scope_key: None,
            scope_attrs: None,
        },
    )
    .map_err(|e| e.to_string())?;

    let params = AxlicIssueParams {
        product_code: None,
        edition: None,
        envelope_id: "ext_01JEC9P0A4B8C2D6E1F5G9H3JM".to_owned(),
        previous_envelope_seq: 11,
        issued_at: "2026-12-03T18:00:00Z".to_owned(),
        contour: InstanceContour::SmbTeam,
        instance_id: None,
        lease_mode: LeaseMode::MonthlyCloudSlice,
        expires_at: Some("2027-12-03T23:59:59Z".to_owned()),
        paid_through_period: Some("2027-12".to_owned()),
        grace_days: 14,
        warn_before_days: 14,
        monotonic_clock_anchor_epoch_sec: 1_796_320_800,
        hw_binding: None,
        hub_identity_pub_key: None,
        online_lease_until: None,
        activation_hold_until: None,
        rebind_lineage_parent: None,
        channels: vec!["ru-federal-2026+".to_owned()],
        updates_until: "2027-12-03T23:59:59Z".to_owned(),
        law_watch_deltas_enabled: true,
        tks_submission_provider: TksSubmissionProvider::AstralOemPrimary,
        tks_submission_orgs_quota: 5,
    };

    let compiled = issuer
        .compile_and_sign(&snapshot, &params)
        .map_err(|e| e.to_string())?;
    assert_eq!(compiled.envelope.payload.envelope_seq, 12);
    assert_eq!(
        compiled
            .envelope
            .payload
            .plane_c_tariffler
            .tariffler_policy_epoch,
        15
    );

    // Tampered Tariffler snapshot MUST be rejected fail-closed!
    let mut bad_snapshot = snapshot;
    bad_snapshot.payload.policy_epoch = 999;
    let err = issuer
        .compile_and_sign(&bad_snapshot, &params)
        .err()
        .ok_or_else(|| "tampered Tariffler snapshot must be rejected".to_owned())?;
    assert_eq!(err.status, 403);

    Ok(())
}

#[test]
fn tariffler_policy_epoch_monotonicity_and_local_hw_probe_roundtrip() -> Result<(), String> {
    // Major 1: policy epoch must be monotonically non-decreasing across advancing envelopeSeq.
    aifina_licensing::evaluate_tariffler_policy_epoch(12, 12).map_err(|e| e.to_string())?;
    aifina_licensing::evaluate_tariffler_policy_epoch(12, 13).map_err(|e| e.to_string())?;
    let rb = aifina_licensing::evaluate_tariffler_policy_epoch(12, 11)
        .err()
        .ok_or_else(|| "decreasing tarifflerPolicyEpoch must fail 409".to_owned())?;
    assert_eq!(rb.status, 409);
    assert_eq!(rb.code, "axioma.license.stale_policy_epoch");

    // Major 2: real host hardware probe must populate canonical traits and satisfy 3-of-5 quorum.
    let probed = aifina_licensing::probe_local_hw_traits();
    assert!(
        probed.len() >= 3,
        "host hardware probe must read at least 3 canonical traits, got {:?}",
        probed.keys().collect::<Vec<_>>()
    );
    if probed.len() == 5 {
        let salt = "00112233445566778899aabbccddeeff";
        let binding = aifina_licensing::build_hw_binding_from_traits(salt, &probed)
            .map_err(|e| e.to_string())?;
        let verdict = aifina_licensing::verify_hw_quorum(&binding, "inst_probe_1", 1, &probed)
            .map_err(|e| e.to_string())?;
        assert!(
            matches!(
                verdict,
                aifina_licensing::HwQuorumVerdict::Valid {
                    matched_count: 5,
                    ..
                }
            ),
            "unchanged host traits must match 5/5: {verdict:?}"
        );
    }
    Ok(())
}
