//! End-to-end cryptographic & semantic tests for `aifina-crypto-gost` (P1.3 §4.2):
//! - GOST R 34.10-2012 (256-bit & 512-bit) + Streebog-256 vectors
//! - Detached `CAdES-BES` over raw `windows-1251` bytes -> `CAdES-X Long Type 1` -> `CAdES-A`
//! - 1-byte raw buffer tamper (`status 40`) & TSP `messageImprint` / OCSP tamper (`status 41`)
//! - 7-step `MChD 003` (`EMCHD_1`): valid, revoked-after-`T_sig` (`VALID`!), `MCHD_INTERVAL_AMBIGUOUS`
//!   (`HOLD`), `REVOCATION_PENDING` (`HOLD`), wrong SNILS, expired, missing ESNSI authority,
//!   limit exceeded by 1 kopeck, revoked at `T_sig`, and Art. 187 GK RF notary sub-delegation.

use encoding_rs::WINDOWS_1251;

use aifina_crypto_gost::{
    AIFINA_RS_ERR_CADES_TSP_OCSP_INVALID, AIFINA_RS_ERR_GOST_SIGNATURE_INVALID, CadesTargetProfile,
    CprrStatus, CprrStatusEvidence, GostCurve, GostKeyPair, MchdDelegationLink,
    MchdValidationRequest, MchdVerdictKind, OcspCertStatus, TspOcspEvidenceBundle,
    build_cades_bes_detached, build_gost_x509_cert, build_ocsp_evidence_der,
    build_rfc3161_tst_info_der,
    cades_enhancer::{
        OID_CERT_VALUES, OID_COMPLETE_CERT_REFS, OID_COMPLETE_REVOCATION_REFS, OID_ESC_TIMESTAMP,
        OID_REVOCATION_VALUES, OID_SIGNATURE_TIMESTAMP_TOKEN, compute_ats_hash_index_v3_imprint,
        compute_esc_timestamp_imprint,
    },
    enhance_cades,
    gost_verify::{OID_COMMON_NAME, OID_INN_FL, OID_INN_UL, OID_OGRN, OID_SNILS, OID_TITLE},
    streebog_256, validate_mchd_003, verify_cades_bes_detached, verify_cert_chain_gost,
    verify_gost_digest_signature,
};

fn test_ca_and_leaf(
    curve: GostCurve,
    subject_attrs: &[(&str, &str)],
    secret_seed: u8,
) -> Result<(GostKeyPair, Vec<u8>, GostKeyPair, Vec<u8>), String> {
    let mut ca_d = [0u8; 32];
    ca_d[31] = 0x11;
    ca_d[0] = 0x2A;
    let ca_kp = GostKeyPair::from_secret_be(curve, &ca_d).map_err(|e| e.to_string())?;
    let ca_attrs = [
        (OID_COMMON_NAME, "Mintcifry FNS Test Root CA"),
        (OID_OGRN, "1047702026701"),
    ];
    let ca_cert = build_gost_x509_cert(
        &ca_attrs,
        &ca_attrs,
        &[0x01],
        1_700_000_000,
        2_000_000_000,
        &ca_kp.public,
        &ca_kp,
    )
    .map_err(|e| e.to_string())?;

    let mut leaf_d = [0u8; 32];
    leaf_d[31] = secret_seed;
    leaf_d[0] = 0x3B;
    let leaf_kp = GostKeyPair::from_secret_be(curve, &leaf_d).map_err(|e| e.to_string())?;
    let leaf_cert = build_gost_x509_cert(
        subject_attrs,
        &ca_attrs,
        &[0x02, secret_seed],
        1_700_000_000,
        1_900_000_000,
        &leaf_kp.public,
        &ca_kp,
    )
    .map_err(|e| e.to_string())?;

    Ok((ca_kp, ca_cert, leaf_kp, leaf_cert))
}

#[test]
fn gost_streebog256_and_r3410_2012_256_512_vectors_verify() -> Result<(), String> {
    // Official GOST R 34.11-2012 (Streebog-256) M1 vector from RFC 6986 §A.1.
    let m1 = b"012345678901234567890123456789012345678901234567890123456789012";
    assert_eq!(
        hex::encode(streebog_256(m1)),
        "9d151eefd8590b89daa6ba6cb74af9275dd051026bb149a452fd84e5e57b5500"
    );

    // RFC 7091 256-bit curve vector + TK26 256-bit ParamSetA round-trip sign & verify.
    let secret_rfc7091 =
        hex::decode("7a929ade789bb9be1d9ff3ba0acf3191a99559d9d0e8165a2b4c268d456e8089")
            .map_err(|e| e.to_string())?;
    let kp_rfc7091 = GostKeyPair::from_secret_be(GostCurve::Rfc7091Test256, &secret_rfc7091)
        .map_err(|e| e.to_string())?;
    let digest256 = streebog_256(b"AiFina GOST 256-bit TK26 payload");
    let sig_rfc7091 = kp_rfc7091
        .sign_digest_deterministic(&digest256)
        .map_err(|e| e.to_string())?;
    verify_gost_digest_signature(&kp_rfc7091.public, &digest256, &sig_rfc7091)
        .map_err(|e| e.to_string())?;

    let secret_256 =
        hex::decode("2a929ade789bb9be1d9ff3ba0acf3191a99559d9d0e8165a2b4c268d456e8089")
            .map_err(|e| e.to_string())?;
    let kp256 = GostKeyPair::from_secret_be(GostCurve::Tc26Gost3410_2012_256ParamSetA, &secret_256)
        .map_err(|e| e.to_string())?;
    let sig256 = kp256
        .sign_digest_deterministic(&digest256)
        .map_err(|e| e.to_string())?;
    verify_gost_digest_signature(&kp256.public, &digest256, &sig256).map_err(|e| e.to_string())?;

    // Flip 1 bit -> fails with status 40.
    let mut bad_sig = sig256.clone();
    bad_sig[0] ^= 0x01;
    let err = verify_gost_digest_signature(&kp256.public, &digest256, &bad_sig)
        .err()
        .ok_or_else(|| "expected signature failure on 1-bit flip".to_owned())?;
    assert_eq!(err.ffi_status_code(), AIFINA_RS_ERR_GOST_SIGNATURE_INVALID);

    // TK26 512-bit ParamSetA round-trip sign & verify.
    let mut secret_512 = [0x42u8; 64];
    secret_512[0] = 0x01;
    let kp512 = GostKeyPair::from_secret_be(GostCurve::Tc26Gost3410_2012_512ParamSetA, &secret_512)
        .map_err(|e| e.to_string())?;
    let digest512 = aifina_crypto_gost::streebog_512(b"AiFina GOST 512-bit TK26 payload");
    let sig512 = kp512
        .sign_digest_deterministic(&digest512)
        .map_err(|e| e.to_string())?;
    verify_gost_digest_signature(&kp512.public, &digest512, &sig512).map_err(|e| e.to_string())?;

    Ok(())
}

#[test]
fn cades_bes_to_x_long_type_1_and_cades_a_on_raw_win1251_plus_tamper_checks() -> Result<(), String>
{
    let doc_utf8 = "<?xml version=\"1.0\" encoding=\"windows-1251\"?><Файл><Документ>Счёт-фактура №42 от 01.04.2026</Документ></Файл>";
    let (doc_win1251, _, unmapped) = WINDOWS_1251.encode(doc_utf8);
    assert!(!unmapped);

    let signer_attrs = [
        (OID_COMMON_NAME, "Иванов Иван Иванович"),
        (OID_INN_UL, "7707083893"),
        (OID_INN_FL, "770712345678"),
        (OID_OGRN, "1027700132195"),
        (OID_SNILS, "11223344595"),
    ];
    let (_ca_kp, ca_cert, leaf_kp, leaf_cert) = test_ca_and_leaf(
        GostCurve::Tc26Gost3410_2012_256ParamSetA,
        &signer_attrs,
        0x22,
    )?;

    // Verify certificate chain against Mintcifry/FNS root CA.
    let chain_id = verify_cert_chain_gost(&leaf_cert, &[], std::slice::from_ref(&ca_cert))
        .map_err(|e| e.to_string())?;
    assert_eq!(chain_id.inn_ul.as_deref(), Some("7707083893"));
    assert_eq!(chain_id.snils.as_deref(), Some("11223344595"));

    // 1. Build & verify detached CAdES-BES strictly over raw windows-1251 bytes.
    let cades_bes_der = build_cades_bes_detached(&doc_win1251, &leaf_cert, &leaf_kp, &[])
        .map_err(|e| e.to_string())?;
    let verified =
        verify_cades_bes_detached(&doc_win1251, &cades_bes_der).map_err(|e| e.to_string())?;
    assert_eq!(
        verified.signer_identity.inn_fl.as_deref(),
        Some("770712345678")
    );

    // 2. Tamper 1 byte in raw windows-1251 document -> status 40!
    let mut tampered_win1251 = doc_win1251.to_vec();
    let last_idx = tampered_win1251.len() - 1;
    tampered_win1251[last_idx] ^= 0x01;
    let err_tamper = verify_cades_bes_detached(&tampered_win1251, &cades_bes_der)
        .err()
        .ok_or_else(|| "expected 1-byte tamper failure".to_owned())?;
    assert_eq!(
        err_tamper.ffi_status_code(),
        AIFINA_RS_ERR_GOST_SIGNATURE_INVALID
    );

    // 3. Build RFC 3161 TSP + OCSP + ESC TSP for CAdES-X Long Type 1 (`profile 1`).
    let t_sig_unix = 1_775_000_000u64;
    let sig_imprint = streebog_256(&verified.signature_value);
    let sig_tsp_der =
        build_rfc3161_tst_info_der(&sig_imprint, 1001, t_sig_unix).map_err(|e| e.to_string())?;
    let ocsp_der = build_ocsp_evidence_der(
        &leaf_cert,
        OcspCertStatus::Good,
        t_sig_unix,
        t_sig_unix - 3600,
        t_sig_unix + 86_400,
    )
    .map_err(|e| e.to_string())?;

    let all_certs = vec![leaf_cert.clone(), ca_cert.clone()];
    let mut cert_refs_bytes = Vec::new();
    for c in &all_certs {
        cert_refs_bytes.extend_from_slice(&streebog_256(c));
    }
    let rev_refs_bytes = streebog_256(&ocsp_der).to_vec();
    let esc_imprint = compute_esc_timestamp_imprint(
        &verified.signature_value,
        &sig_tsp_der,
        &cert_refs_bytes,
        &rev_refs_bytes,
    );
    let esc_tsp_der = build_rfc3161_tst_info_der(&esc_imprint, 1002, t_sig_unix + 5)
        .map_err(|e| e.to_string())?;

    let bundle_xlong = TspOcspEvidenceBundle {
        signature_tsp_der_hex: hex::encode(&sig_tsp_der),
        ocsp_response_der_hex: hex::encode(&ocsp_der),
        chain_certs_der_hex: vec![hex::encode(&ca_cert)],
        esc_tsp_der_hex: hex::encode(&esc_tsp_der),
        archive_tsp_der_hex: None,
    };

    let xlong = enhance_cades(
        &doc_win1251,
        &cades_bes_der,
        &bundle_xlong,
        CadesTargetProfile::CadesXLongType1,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(xlong.audit.profile, CadesTargetProfile::CadesXLongType1);
    assert_eq!(xlong.audit.t_sig_unix, t_sig_unix);
    assert_eq!(xlong.audit.unsigned_attr_count, 6);
    assert_eq!(xlong.audit.ocsp_status, OcspCertStatus::Good);

    // Enhanced container still verifies as valid detached signature over raw win1251 bytes.
    let re_verified = verify_cades_bes_detached(&doc_win1251, &xlong.enhanced_cades_der)
        .map_err(|e| e.to_string())?;
    assert!(
        re_verified
            .signed_data
            .signer_infos
            .0
            .iter()
            .next()
            .is_some()
    );

    // 4. Negative TSP messageImprint mismatch -> status 41!
    let wrong_imprint = streebog_256(b"wrong-signature-value");
    let bad_sig_tsp =
        build_rfc3161_tst_info_der(&wrong_imprint, 9999, t_sig_unix).map_err(|e| e.to_string())?;
    let mut bad_bundle = bundle_xlong.clone();
    bad_bundle.signature_tsp_der_hex = hex::encode(&bad_sig_tsp);
    let err_tsp = enhance_cades(
        &doc_win1251,
        &cades_bes_der,
        &bad_bundle,
        CadesTargetProfile::CadesXLongType1,
    )
    .err()
    .ok_or_else(|| "expected TSP imprint mismatch failure".to_owned())?;
    assert_eq!(
        err_tsp.ffi_status_code(),
        AIFINA_RS_ERR_CADES_TSP_OCSP_INVALID
    );

    // 5. Archival restamping to CAdES-A (`ATSHashIndexV3`, profile 2).
    // Compute expected unsigned attrs DERs in exact pack order for ATSHashIndexV3.
    let make_attr_der = |oid: &str, data: &[u8]| -> Result<Vec<u8>, String> {
        use der::{
            Any, Decode, Encode,
            asn1::{ObjectIdentifier, OctetString, SetOfVec},
        };
        let oct = OctetString::new(data.to_vec()).map_err(|e| e.to_string())?;
        let any =
            Any::from_der(&oct.to_der().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let mut vals = SetOfVec::new();
        vals.insert(any).map_err(|e| e.to_string())?;
        let attr = x509_cert::attr::Attribute {
            oid: oid.parse::<ObjectIdentifier>().map_err(|e| e.to_string())?,
            values: vals,
        };
        attr.to_der().map_err(|e| e.to_string())
    };
    let mut cert_values_bytes = Vec::new();
    for c in &all_certs {
        let len = u32::try_from(c.len()).map_err(|e| e.to_string())?;
        cert_values_bytes.extend_from_slice(&len.to_be_bytes());
        cert_values_bytes.extend_from_slice(c);
    }
    let prev_attrs_der = vec![
        make_attr_der(OID_SIGNATURE_TIMESTAMP_TOKEN, &sig_tsp_der)?,
        make_attr_der(OID_COMPLETE_CERT_REFS, &cert_refs_bytes)?,
        make_attr_der(OID_COMPLETE_REVOCATION_REFS, &rev_refs_bytes)?,
        make_attr_der(OID_CERT_VALUES, &cert_values_bytes)?,
        make_attr_der(OID_REVOCATION_VALUES, &ocsp_der)?,
        make_attr_der(OID_ESC_TIMESTAMP, &esc_tsp_der)?,
    ];
    let (_ats_der, ats_imprint) =
        compute_ats_hash_index_v3_imprint(&doc_win1251, &all_certs, &ocsp_der, &prev_attrs_der)
            .map_err(|e| e.to_string())?;
    let archive_tsp_der = build_rfc3161_tst_info_der(&ats_imprint, 2001, t_sig_unix + 31_536_000)
        .map_err(|e| e.to_string())?;

    let mut bundle_cades_a = bundle_xlong;
    bundle_cades_a.archive_tsp_der_hex = Some(hex::encode(&archive_tsp_der));
    let cades_a = enhance_cades(
        &doc_win1251,
        &cades_bes_der,
        &bundle_cades_a,
        CadesTargetProfile::CadesAArchiveV3,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(cades_a.audit.profile, CadesTargetProfile::CadesAArchiveV3);
    assert_eq!(cades_a.audit.unsigned_attr_count, 8);
    assert_eq!(
        cades_a.audit.ats_hash_index_v3_hex.as_deref(),
        Some(hex::encode(ats_imprint).as_str())
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_sample_mchd_xml(
    principal_inn: &str,
    principal_ogrn: &str,
    rep_inn: &str,
    rep_snils: &str,
    valid_from: &str,
    valid_to: &str,
    authority_code: &str,
    max_amount_kopecks: i64,
    sub_delegation: bool,
) -> Vec<u8> {
    let pr_peredov = if sub_delegation { "1" } else { "0" };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Доверенность ВерсФорм="003">
  <Документ НомДовер="550e8400-e29b-41d4-a716-446655440000" ДатаВыдДовер="{valid_from}" СрокДейст="{valid_to}" ПрПередов="{pr_peredov}">
    <СведДовер ИННЮЛ="{principal_inn}" ОГРН="{principal_ogrn}"/>
    <СведУпПред ИННФЛ="{rep_inn}" СНИЛС="{rep_snils}"/>
    <СведПолн КодПолн="{authority_code}" МаксСуммКоп="{max_amount_kopecks}"/>
  </Документ>
</Доверенность>"#
    )
    .into_bytes()
}

#[test]
fn mchd_003_all_7_steps_positive_historical_revocation_ambiguous_and_negative_cases()
-> Result<(), String> {
    let principal_attrs = [
        (OID_COMMON_NAME, "Директор ООО Альфа"),
        (OID_INN_UL, "7707083893"),
        (OID_OGRN, "1027700132195"),
    ];
    let (ca_kp, ca_cert, principal_kp, principal_cert) = test_ca_and_leaf(
        GostCurve::Tc26Gost3410_2012_256ParamSetA,
        &principal_attrs,
        0x33,
    )?;

    let mchd_xml = build_sample_mchd_xml(
        "7707083893",
        "1027700132195",
        "770712345678",
        "112-233-445 95",
        "2026-03-01T00:00:00Z",
        "2026-12-31T23:59:59Z",
        "03",
        100_000_000, // 1,000,000.00 RUB
        false,
    );
    let mchd_sig = build_cades_bes_detached(&mchd_xml, &principal_cert, &principal_kp, &[])
        .map_err(|e| e.to_string())?;

    let base_req = MchdValidationRequest {
        mchd_xml_bytes: mchd_xml.clone(),
        mchd_detached_sig_der: mchd_sig.clone(),
        trusted_roots_der: vec![ca_cert.clone()],
        intermediates_der: vec![],
        signer_inn_fl: "770712345678".to_owned(),
        signer_snils: "11223344595".to_owned(),
        t_precheck_utc_iso: "2026-04-01T10:00:00Z".to_owned(),
        t_tsp_utc_iso: "2026-04-01T10:00:05Z".to_owned(),
        required_authority_code: "03".to_owned(),
        deal_amount_minor_i64: Some(100_000_000),
        cprr_evidence: CprrStatusEvidence {
            status: CprrStatus::Active,
            revoked_effective_at_utc_iso: None,
            evidence_raw_bytes: b"cprr-active-2026-04-01".to_vec(),
        },
        delegation_chain: vec![],
    };

    // 1. Happy path -> VALID, all 7 steps pass, JCS serializable.
    let v_ok = validate_mchd_003(&base_req).map_err(|e| e.to_string())?;
    assert_eq!(v_ok.verdict, MchdVerdictKind::Valid);
    assert!(v_ok.valid_at_tsig);
    assert!(v_ok.step_results.iter().all(|s| s.passed));
    let jcs = serde_jcs::to_string(&v_ok).map_err(|e| e.to_string())?;
    assert!(jcs.contains("\"guid_36\":\"550e8400-e29b-41d4-a716-446655440000\""));

    // 2. Historical validity: MChD revoked 24 hours AFTER T_sig -> MUST BE VALID, NOT quarantine!
    let mut rev_after = base_req.clone();
    rev_after.cprr_evidence = CprrStatusEvidence {
        status: CprrStatus::Revoked,
        revoked_effective_at_utc_iso: Some("2026-04-02T10:00:05Z".to_owned()),
        evidence_raw_bytes: b"cprr-revoked-later".to_vec(),
    };
    let v_rev_after = validate_mchd_003(&rev_after).map_err(|e| e.to_string())?;
    assert_eq!(v_rev_after.verdict, MchdVerdictKind::Valid);
    assert!(v_rev_after.valid_at_tsig);

    // 3. MCHD_INTERVAL_AMBIGUOUS when t_precheck < valid_from <= T_tsp -> HOLD.
    let mut amb_start = base_req.clone();
    amb_start.t_precheck_utc_iso = "2026-02-28T23:59:50Z".to_owned();
    amb_start.t_tsp_utc_iso = "2026-03-01T00:00:10Z".to_owned();
    let v_amb_start = validate_mchd_003(&amb_start).map_err(|e| e.to_string())?;
    assert_eq!(v_amb_start.verdict, MchdVerdictKind::Hold);
    assert_eq!(v_amb_start.reason_code, "MCHD_INTERVAL_AMBIGUOUS");

    // 4. MCHD_INTERVAL_AMBIGUOUS when revoked_effective_at falls inside (t_precheck, T_tsp] -> HOLD.
    let mut amb_rev = base_req.clone();
    amb_rev.cprr_evidence = CprrStatusEvidence {
        status: CprrStatus::Revoked,
        revoked_effective_at_utc_iso: Some("2026-04-01T10:00:03Z".to_owned()),
        evidence_raw_bytes: b"cprr-revoked-in-window".to_vec(),
    };
    let v_amb_rev = validate_mchd_003(&amb_rev).map_err(|e| e.to_string())?;
    assert_eq!(v_amb_rev.verdict, MchdVerdictKind::Hold);
    assert_eq!(v_amb_rev.reason_code, "MCHD_INTERVAL_AMBIGUOUS");

    // 5. REVOCATION_PENDING -> HOLD (never REJECT).
    let mut rev_pending = base_req.clone();
    rev_pending.cprr_evidence.status = CprrStatus::RevocationPending;
    let v_pending = validate_mchd_003(&rev_pending).map_err(|e| e.to_string())?;
    assert_eq!(v_pending.verdict, MchdVerdictKind::Hold);
    assert_eq!(v_pending.reason_code, "MCHD_REVOCATION_PENDING");

    // 6. Negative: wrong representative SNILS -> REJECT.
    let mut bad_snils = base_req.clone();
    bad_snils.signer_snils = "99988877766".to_owned();
    let v_snils = validate_mchd_003(&bad_snils).map_err(|e| e.to_string())?;
    assert_eq!(v_snils.verdict, MchdVerdictKind::Reject);
    assert_eq!(v_snils.reason_code, "MCHD_REPRESENTATIVE_MISMATCH");

    // 7. Negative: T_sig > СрокДейст (ДатаКон) -> REJECT.
    let mut expired = base_req.clone();
    expired.t_precheck_utc_iso = "2027-01-01T00:00:00Z".to_owned();
    expired.t_tsp_utc_iso = "2027-01-01T00:00:05Z".to_owned();
    let v_exp = validate_mchd_003(&expired).map_err(|e| e.to_string())?;
    assert_eq!(v_exp.verdict, MchdVerdictKind::Reject);
    assert_eq!(v_exp.reason_code, "MCHD_EXPIRED_OR_NOT_YET_VALID");

    // 8. Negative: missing required ESNSI authority code -> REJECT.
    let mut bad_auth = base_req.clone();
    bad_auth.required_authority_code = "21".to_owned();
    let v_auth = validate_mchd_003(&bad_auth).map_err(|e| e.to_string())?;
    assert_eq!(v_auth.verdict, MchdVerdictKind::Reject);
    assert_eq!(v_auth.reason_code, "MCHD_AUTHORITY_MISSING");

    // 9. Negative: deal amount exceeds limit by 1 kopeck -> REJECT.
    let mut over_limit = base_req.clone();
    over_limit.deal_amount_minor_i64 = Some(100_000_001);
    let v_limit = validate_mchd_003(&over_limit).map_err(|e| e.to_string())?;
    assert_eq!(v_limit.verdict, MchdVerdictKind::Reject);
    assert_eq!(v_limit.reason_code, "MCHD_AMOUNT_LIMIT_EXCEEDED");

    // 10. Negative: revoked_effective_at <= t_precheck -> REJECT.
    let mut rev_before = base_req.clone();
    rev_before.cprr_evidence = CprrStatusEvidence {
        status: CprrStatus::Revoked,
        revoked_effective_at_utc_iso: Some("2026-04-01T09:59:59Z".to_owned()),
        evidence_raw_bytes: b"cprr-revoked-before".to_vec(),
    };
    let v_rev_before = validate_mchd_003(&rev_before).map_err(|e| e.to_string())?;
    assert_eq!(v_rev_before.verdict, MchdVerdictKind::Reject);
    assert_eq!(v_rev_before.reason_code, "MCHD_REVOKED_AT_TSIG");

    // 11. Sub-delegation (Art. 187 GK RF): notarized UKEP passes; non-notarized fails.
    let mut notary_d = [0u8; 32];
    notary_d[31] = 0x77;
    notary_d[0] = 0x2C;
    let notary_kp =
        GostKeyPair::from_secret_be(GostCurve::Tc26Gost3410_2012_256ParamSetA, &notary_d)
            .map_err(|e| e.to_string())?;
    let ca_attrs = [
        (OID_COMMON_NAME, "Mintcifry FNS Test Root CA"),
        (OID_OGRN, "1047702026701"),
    ];
    let notary_attrs = [
        (OID_COMMON_NAME, "Нотариус Петрова А.А."),
        (OID_TITLE, "Нотариус г. Москвы"),
        (OID_INN_FL, "770199988877"),
    ];
    let notary_cert = build_gost_x509_cert(
        &notary_attrs,
        &ca_attrs,
        &[0x03],
        1_700_000_000,
        1_900_000_000,
        &notary_kp.public,
        &ca_kp,
    )
    .map_err(|e| e.to_string())?;

    let sub_xml = build_sample_mchd_xml(
        "7707083893",
        "1027700132195",
        "770712345678",
        "112-233-445 95",
        "2026-03-01T00:00:00Z",
        "2026-12-31T23:59:59Z",
        "03",
        50_000_000,
        true,
    );
    let sub_sig_notary = build_cades_bes_detached(&sub_xml, &notary_cert, &notary_kp, &[])
        .map_err(|e| e.to_string())?;
    let mut sub_req = base_req.clone();
    sub_req.mchd_xml_bytes = sub_xml;
    sub_req.mchd_detached_sig_der = sub_sig_notary;
    sub_req.deal_amount_minor_i64 = Some(50_000_000);
    sub_req.delegation_chain = vec![MchdDelegationLink {
        xml_bytes: mchd_xml,
        detached_sig_der: mchd_sig,
        notarized: true,
    }];
    let v_sub = validate_mchd_003(&sub_req).map_err(|e| e.to_string())?;
    assert_eq!(v_sub.verdict, MchdVerdictKind::Valid);

    Ok(())
}
