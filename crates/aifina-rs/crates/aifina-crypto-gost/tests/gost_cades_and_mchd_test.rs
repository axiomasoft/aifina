//! End-to-end cryptographic & MChD `003` (`EMCHD_1`) tests for `aifina-crypto-gost` (Wave 0):
//! - Official GOST R 34.11-2012 (Streebog-256 M1 RFC 6986 §A.1 & Streebog-512) via RustCrypto
//! - FSB SKZI certification gate (CryptoPro CSP 4.0 & ViPNet CSP 4.4.8 blocked; 5.0 R3 & 4.5 allowed)
//! - `SkziCryptoProvider` fail-closed guards (`HumanActorProof` 300s TTL, 402-FZ detached-only, missing `libcades.so`)
//! - Compressed 7-step MChD `003` (`EMCHD_1`) validator (Order FNS 1001, ESNSI exact `(code, name)`,
//!   3-field CPRR tuple + TTL 0s/300s fail-closed 503, revocation date vs signing date, sub-delegation depth <= 8).

use aifina_core::{ActorId, BusinessDate, PrefixedUlid, ProblemDetails, SessionId};
use aifina_crypto_gost::{
    CprrStatus, CprrThreeFieldEvidence, Mchd003ValidationInput, MchdParentLink, SkziCryptoProvider,
    SkziIdentity, check_skzi_fsb_gate, inspect_cms_der, streebog_256, streebog_512,
    validate_mchd_003,
};
use aifina_ports::{
    CadesLevel, CmsMetadata, CmsSignature, CryptoProvider, HumanActorProof, SignRequest,
    VerificationReport, XsdValidationReport, XsdValidator,
};

struct StubXsd {
    accept: bool,
}

impl XsdValidator for StubXsd {
    fn validate(
        &self,
        _xml_bytes: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        Ok(XsdValidationReport {
            valid: self.accept,
            schema_id: schema_id.to_owned(),
            engine: "stub".to_owned(),
            elapsed_ms: 0,
            violations: Vec::new(),
        })
    }
}

struct StubCrypto {
    valid: bool,
    level: CadesLevel,
}

impl CryptoProvider for StubCrypto {
    fn sign_detached(
        &self,
        _req: SignRequest,
        _proof: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "stub",
        ))
    }

    fn verify_detached(
        &self,
        _payload: &[u8],
        sig: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "attached forbidden",
            ));
        }
        Ok(VerificationReport {
            valid: self.valid,
            cades_level: self.level,
            status_code: 0,
            trusted_tsp_gen_time_ms: Some(1_775_000_000_000),
            min_tsa_cert_not_after_ms: Some(1_900_000_000_000),
            signer_inn: "7707083893".to_owned(),
            signer_snils: None,
            cert_serial_hex: "0102".to_owned(),
            skzi_product: "CryptoPro CSP".to_owned(),
            skzi_version: "5.0 R3".to_owned(),
        })
    }

    fn enhance_cades(
        &self,
        _sig: &CmsSignature,
        _target: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "stub",
        ))
    }

    fn inspect_cms_metadata(&self, _sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "stub",
        ))
    }
}

#[test]
fn streebog_256_m1_rfc6986_and_streebog_512_match_known_vectors() {
    let m1 = b"012345678901234567890123456789012345678901234567890123456789012";
    assert_eq!(
        hex::encode(streebog_256(m1)),
        "9d151eefd8590b89daa6ba6cb74af9275dd051026bb149a452fd84e5e57b5500"
    );
    let h512 = streebog_512(m1);
    assert_eq!(
        hex::encode(h512),
        "1b54d01a4af5b9d5cc3d86d68d285462b19abc2475222f35c085122be4ba1ffa\
         00ad30f8767b3a82384c6574f024c311e2a481332b08ef7f41797891c1646f48"
    );
}

#[test]
fn fsb_skzi_gate_blocks_csp_40_and_vipnet_448_after_cutoff() -> Result<(), String> {
    let before_cutoff = BusinessDate::parse("2026-12-27").map_err(|e| e.to_string())?;
    let on_cutoff = BusinessDate::parse("2026-12-28").map_err(|e| e.to_string())?;

    // CryptoPro CSP 4.0 -> hard blocked unconditionally (422 aifina.crypto.expired_skzi)
    let csp40 = SkziIdentity {
        product: "CryptoPro CSP".to_owned(),
        version: "4.0.9963".to_owned(),
    };
    let err40 = check_skzi_fsb_gate(&csp40, before_cutoff)
        .err()
        .ok_or_else(|| "CSP 4.0 must be blocked".to_owned())?;
    assert_eq!(err40.code, "aifina.crypto.expired_skzi");
    assert_eq!(err40.status, 422);

    // ViPNet CSP 4.4.8 -> allowed before 2026-12-28, blocked on/after 2026-12-28
    let vipnet448 = SkziIdentity {
        product: "ViPNet CSP".to_owned(),
        version: "4.4.8".to_owned(),
    };
    check_skzi_fsb_gate(&vipnet448, before_cutoff).map_err(|e| e.detail)?;
    let err_vip = check_skzi_fsb_gate(&vipnet448, on_cutoff)
        .err()
        .ok_or_else(|| "ViPNet 4.4.8 must be blocked on 2026-12-28".to_owned())?;
    assert_eq!(err_vip.code, "aifina.crypto.expired_skzi");

    // CryptoPro CSP 5.0 R3 & ViPNet CSP 4.5 -> allowed
    let csp50 = SkziIdentity {
        product: "CryptoPro CSP".to_owned(),
        version: "5.0.13003".to_owned(),
    };
    check_skzi_fsb_gate(&csp50, on_cutoff).map_err(|e| e.detail)?;

    let vipnet45 = SkziIdentity {
        product: "ViPNet CSP".to_owned(),
        version: "4.5.0".to_owned(),
    };
    check_skzi_fsb_gate(&vipnet45, on_cutoff).map_err(|e| e.detail)?;
    Ok(())
}

#[test]
fn skzi_crypto_provider_enforces_human_proof_detached_only_and_invalid_cms() -> Result<(), String> {
    let today = BusinessDate::parse("2026-04-15").map_err(|e| e.to_string())?;
    let valid_skzi = SkziIdentity {
        product: "CryptoPro CSP".to_owned(),
        version: "5.0.13003".to_owned(),
    };
    let mut provider = SkziCryptoProvider::new(valid_skzi, today, 1_775_000_100);
    provider.libcades_path = "/nonexistent/libcades.so".to_owned();

    let actor_id = ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let session_id =
        SessionId::parse("ses_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let doc_id =
        PrefixedUlid::parse("doc_01J00000000000000000000001").map_err(|e| e.to_string())?;

    // 1. Expired HumanActorProof (> 300s) rejected with 403 ai_execution_forbidden.
    let expired_proof = HumanActorProof {
        actor_user_id: actor_id.clone(),
        session_id: session_id.clone(),
        proof_token: "webauthn.ok".to_owned(),
        issued_at_epoch_seconds: 1_775_000_100 - 301,
        max_age_seconds: 300,
    };
    let err_proof = provider
        .sign_detached(
            SignRequest {
                doc_id: doc_id.clone(),
                payload_digest_streebog256: streebog_256(b"hello"),
                cert_thumbprint_sha1: "aa".to_owned(),
                target_level: CadesLevel::CadesXLongType1,
                tsa_url: None,
            },
            &expired_proof,
        )
        .err()
        .ok_or_else(|| "expired proof must fail".to_owned())?;
    assert_eq!(err_proof.status, 403);

    // 2. Attached CMS signature rejected unconditionally (402-FZ policy).
    let attached_sig = CmsSignature {
        der_bytes: vec![0x30, 0x00],
        detached: false,
        level: CadesLevel::CadesBes,
    };
    let err_att = provider
        .verify_detached(b"hello", &attached_sig)
        .err()
        .ok_or_else(|| "attached CMS must fail".to_owned())?;
    assert_eq!(err_att.status, 400);

    // 3. Malformed DER CMS rejected by inspect_cms_der.
    assert!(inspect_cms_der(&[0xFF, 0x00, 0x01]).is_err());

    // 4. Valid proof but missing libcades.so fails closed with 503.
    let valid_proof = HumanActorProof {
        actor_user_id: actor_id,
        session_id,
        proof_token: "webauthn.ok".to_owned(),
        issued_at_epoch_seconds: 1_775_000_050,
        max_age_seconds: 300,
    };
    let err_missing = provider
        .sign_detached(
            SignRequest {
                doc_id,
                payload_digest_streebog256: streebog_256(b"hello"),
                cert_thumbprint_sha1: "aa".to_owned(),
                target_level: CadesLevel::CadesXLongType1,
                tsa_url: None,
            },
            &valid_proof,
        )
        .err()
        .ok_or_else(|| "missing libcades.so must fail closed".to_owned())?;
    assert_eq!(err_missing.status, 503);
    Ok(())
}

#[test]
fn mchd_003_seven_step_validation_positive_and_negative_matrix() -> Result<(), String> {
    let valid_xml_str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Доверенность ВерсФорм="EMCHD_1">
  <СвДов НомДовер="550e8400-e29b-41d4-a716-446655440000" ДатаВыдДовер="2026-01-01" СрокДейст="2026-12-31"/>
  <СвДоверит ИННЮЛ="7707083893"/>
  <СвУпПред ИННФЛ="770712345678" СНИЛС="11223344595" ДатаРожд="1985-05-12" ФИО="Иванов Иван Иванович"/>
  <МашПолн КодПолн="FNS_03" НаимПолн="Подписание налоговой отчетности"/>
</Доверенность>"#;
    let valid_xml = valid_xml_str.as_bytes();

    let xsd_ok = StubXsd { accept: true };
    let crypto_ok = StubCrypto {
        valid: true,
        level: CadesLevel::CadesXLongType1,
    };
    let sig_ok = CmsSignature {
        der_bytes: vec![1, 2, 3],
        detached: true,
        level: CadesLevel::CadesXLongType1,
    };
    let cprr_ok = CprrThreeFieldEvidence {
        mchd_guid: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        principal_inn: "7707083893".to_owned(),
        representative_inn: "770712345678".to_owned(),
        status: CprrStatus::Active,
        cache_age_seconds: 120,
        revoked_on: None,
    };
    let signing_date = BusinessDate::parse("2026-04-01").map_err(|e| e.to_string())?;

    let base_input = Mchd003ValidationInput {
        xml_bytes: valid_xml,
        schema_id: "EMCHD_1",
        grantor_signature: &sig_ok,
        signer_inn: "770712345678",
        signer_snils: "11223344595",
        required_authority_code: "FNS_03",
        required_authority_name: "Подписание налоговой отчетности",
        signing_date,
        is_tax_declaration: false,
        cprr_evidence: Some(&cprr_ok),
        parent_chain: &[],
    };

    // 1. Happy path -> VALID.
    let verdict = validate_mchd_003(&base_input, &xsd_ok, &crypto_ok).map_err(|e| e.detail)?;
    assert_eq!(verdict.mchd_guid, "550e8400-e29b-41d4-a716-446655440000");
    assert_eq!(verdict.authority_codes, vec!["FNS_03".to_owned()]);

    // 2. Step 1: Legacy version `002` rejected.
    let legacy_xml = valid_xml_str.replace("EMCHD_1", "002");
    let mut legacy_in = base_input.clone();
    legacy_in.xml_bytes = legacy_xml.as_bytes();
    assert!(validate_mchd_003(&legacy_in, &xsd_ok, &crypto_ok).is_err());

    // 3. Step 2: ESNSI name mismatch rejected (Order FNS 1001 requires exact (code, name) pair).
    let mut bad_esnsi = base_input.clone();
    bad_esnsi.required_authority_name = "Неверное наименование";
    assert!(validate_mchd_003(&bad_esnsi, &xsd_ok, &crypto_ok).is_err());

    // 4. Step 3: Non-archival CAdES-BES grantor signature rejected.
    let crypto_bes = StubCrypto {
        valid: true,
        level: CadesLevel::CadesBes,
    };
    assert!(validate_mchd_003(&base_input, &xsd_ok, &crypto_bes).is_err());

    // 5. Step 4: Missing CPRR evidence -> fail-closed 503.
    let mut no_cprr = base_input.clone();
    no_cprr.cprr_evidence = None;
    let err_503 = validate_mchd_003(&no_cprr, &xsd_ok, &crypto_ok)
        .err()
        .ok_or_else(|| "missing CPRR must fail with 503".to_owned())?;
    assert_eq!(err_503.status, 503);

    // 6. Step 4b: Tax declaration requires online CPRR (`TTL = 0`), cached 120s -> 503.
    let mut tax_cached = base_input.clone();
    tax_cached.is_tax_declaration = true;
    let err_tax = validate_mchd_003(&tax_cached, &xsd_ok, &crypto_ok)
        .err()
        .ok_or_else(|| "cached CPRR on tax declaration must fail with 503".to_owned())?;
    assert_eq!(err_tax.status, 503);

    // 7. Step 5: Revoked AFTER signing_date -> VALID; revoked ON signing_date -> REJECTED.
    let cprr_rev_after = CprrThreeFieldEvidence {
        status: CprrStatus::Revoked,
        revoked_on: Some(BusinessDate::parse("2026-04-02").map_err(|e| e.to_string())?),
        ..cprr_ok.clone()
    };
    let mut rev_after_in = base_input.clone();
    rev_after_in.cprr_evidence = Some(&cprr_rev_after);
    validate_mchd_003(&rev_after_in, &xsd_ok, &crypto_ok).map_err(|e| e.detail)?;

    let cprr_rev_on = CprrThreeFieldEvidence {
        status: CprrStatus::Revoked,
        revoked_on: Some(signing_date),
        ..cprr_ok.clone()
    };
    let mut rev_on_in = base_input.clone();
    rev_on_in.cprr_evidence = Some(&cprr_rev_on);
    assert!(validate_mchd_003(&rev_on_in, &xsd_ok, &crypto_ok).is_err());

    // 8. Step 6: Valid sub-delegation passes; depth > 8 rejected.
    let parent_ok = MchdParentLink {
        guid: "parent-1".to_owned(),
        allows_subdelegation: true,
        authority_codes: vec!["FNS_03".to_owned()],
    };
    let mut with_parent = base_input.clone();
    let chain_1 = vec![parent_ok.clone()];
    with_parent.parent_chain = &chain_1;
    validate_mchd_003(&with_parent, &xsd_ok, &crypto_ok).map_err(|e| e.detail)?;

    let chain_9 = vec![parent_ok; 9];
    let mut too_deep = base_input.clone();
    too_deep.parent_chain = &chain_9;
    assert!(validate_mchd_003(&too_deep, &xsd_ok, &crypto_ok).is_err());

    // 9. Step 7: Signer SNILS mismatch & out-of-window signing_date rejected.
    let mut wrong_snils = base_input.clone();
    wrong_snils.signer_snils = "99999999999";
    assert!(validate_mchd_003(&wrong_snils, &xsd_ok, &crypto_ok).is_err());

    let mut expired_in = base_input;
    expired_in.signing_date = BusinessDate::parse("2027-01-01").map_err(|e| e.to_string())?;
    assert!(validate_mchd_003(&expired_in, &xsd_ok, &crypto_ok).is_err());

    Ok(())
}

#[cfg(unix)]
#[test]
fn skzi_crypto_provider_executes_sign_verify_and_enhance_with_loaded_libcades() -> Result<(), String>
{
    let dir = std::env::temp_dir().join(format!("aifina-mock-cades-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let c_src = dir.join("mock_libcades.c");
    let so_path = dir.join("libmock_cades.so");

    // Minimal mock libcades exporting the 5 CryptoPro CAdES symbols with a valid DER SignedData
    // carrying GOST R 34.11-2012 (Streebog-256, OID 1.2.643.7.1.1.2.2).
    let mock_c = r#"
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    unsigned int cbData;
    unsigned char *pbData;
} CRYPT_DATA_BLOB;

typedef struct {
    unsigned int dwSize;
    unsigned int dwStatus;
    const void *pSignerCert;
    const void *pSigningTime;
    const void *pReserved;
} CADES_VERIFICATION_INFO;

static const unsigned char VALID_CMS_DER[] = {
    0x30, 0x2F,
    0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02,
    0xA0, 0x22,
    0x30, 0x20,
    0x02, 0x01, 0x01,
    0x31, 0x0C, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x85, 0x03, 0x07, 0x01, 0x01, 0x02, 0x02,
    0x30, 0x0B, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01,
    0x31, 0x00
};

static CRYPT_DATA_BLOB *alloc_cms_blob(void) {
    CRYPT_DATA_BLOB *b = (CRYPT_DATA_BLOB *)malloc(sizeof(CRYPT_DATA_BLOB));
    if (!b) return NULL;
    b->cbData = (unsigned int)sizeof(VALID_CMS_DER);
    b->pbData = (unsigned char *)malloc(sizeof(VALID_CMS_DER));
    if (!b->pbData) { free(b); return NULL; }
    memcpy(b->pbData, VALID_CMS_DER, sizeof(VALID_CMS_DER));
    return b;
}

int CadesFreeBlob(CRYPT_DATA_BLOB *pBlob) {
    if (pBlob) {
        free(pBlob->pbData);
        free(pBlob);
    }
    return 1;
}

int CadesFreeVerificationInfo(void *pInfo) {
    free(pInfo);
    return 1;
}

int CadesSignHash(const void *pPara, const unsigned char *pbHash, unsigned int cbHash,
                  const char *pszAlg, CRYPT_DATA_BLOB **ppOut) {
    if (!pPara || !pbHash || cbHash != 32 || !pszAlg || !ppOut) return 0;
    *ppOut = alloc_cms_blob();
    return (*ppOut != NULL) ? 1 : 0;
}

int CadesVerifyDetachedMessage(const void *pPara, unsigned int dwIdx,
                               const unsigned char *pbSig, unsigned int cbSig,
                               unsigned int cToBeSigned,
                               const unsigned char **rgpbToBeSigned,
                               const unsigned int *rgcbToBeSigned,
                               CADES_VERIFICATION_INFO **ppInfo) {
    (void)dwIdx;
    if (!pPara || !pbSig || cbSig == 0 || cToBeSigned != 1 || !rgpbToBeSigned || !rgcbToBeSigned || !ppInfo) {
        return 0;
    }
    CADES_VERIFICATION_INFO *info = (CADES_VERIFICATION_INFO *)calloc(1, sizeof(CADES_VERIFICATION_INFO));
    if (!info) return 0;
    info->dwSize = (unsigned int)sizeof(CADES_VERIFICATION_INFO);
    if (rgcbToBeSigned[0] == 13 && memcmp(rgpbToBeSigned[0], "valid-payload", 13) == 0) {
        info->dwStatus = 0;
    } else {
        info->dwStatus = 0x80091007u;
    }
    *ppInfo = info;
    return 1;
}

int CadesEnhanceMessage(const void *pPara, unsigned int dwIdx,
                        const unsigned char *pbSig, unsigned int cbSig,
                        CRYPT_DATA_BLOB **ppOut) {
    (void)dwIdx;
    if (!pPara || !pbSig || cbSig == 0 || !ppOut) return 0;
    *ppOut = alloc_cms_blob();
    return (*ppOut != NULL) ? 1 : 0;
}
"#;
    std::fs::write(&c_src, mock_c).map_err(|e| e.to_string())?;
    let status = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-O2", "-o"])
        .arg(&so_path)
        .arg(&c_src)
        .status()
        .map_err(|e| format!("failed to invoke cc: {e}"))?;
    assert!(status.success(), "failed to compile mock libcades.so");

    let today = BusinessDate::parse("2026-04-15").map_err(|e| e.to_string())?;
    let mut provider = SkziCryptoProvider::new(
        SkziIdentity {
            product: "CryptoPro CSP".to_owned(),
            version: "5.0.13003".to_owned(),
        },
        today,
        1_775_000_100,
    );
    provider.libcades_path = so_path.display().to_string();
    provider.tsa_url = Some("http://tsp.example.invalid/tsp/tsp.srf".to_owned());

    let proof = HumanActorProof {
        actor_user_id: ActorId::parse("usr_01J00000000000000000000001")
            .map_err(|e| e.to_string())?,
        session_id: SessionId::parse("ses_01J00000000000000000000001")
            .map_err(|e| e.to_string())?,
        proof_token: "webauthn.ok".to_owned(),
        issued_at_epoch_seconds: 1_775_000_080,
        max_age_seconds: 300,
    };

    // 1. sign_detached succeeds via loaded libcades (no unconditional 503!).
    let sig = provider
        .sign_detached(
            SignRequest {
                doc_id: PrefixedUlid::parse("doc_01J00000000000000000000001")
                    .map_err(|e| e.to_string())?,
                payload_digest_streebog256: streebog_256(b"valid-payload"),
                cert_thumbprint_sha1: "aabbcc".to_owned(),
                target_level: CadesLevel::CadesXLongType1,
                tsa_url: None,
            },
            &proof,
        )
        .map_err(|e| e.detail)?;
    assert!(sig.detached);
    assert_eq!(sig.level, CadesLevel::CadesXLongType1);
    let meta = provider.inspect_cms_metadata(&sig).map_err(|e| e.detail)?;
    assert_eq!(meta.digest_oid, "1.2.643.7.1.1.2.2");

    // 2. verify_detached succeeds for authentic payload & flags tampered payload as invalid.
    let rep_ok = provider
        .verify_detached(b"valid-payload", &sig)
        .map_err(|e| e.detail)?;
    assert!(rep_ok.valid);
    assert_eq!(rep_ok.status_code, 0);
    assert_eq!(rep_ok.skzi_product, "CryptoPro CSP");

    let rep_bad = provider
        .verify_detached(b"tampered-data", &sig)
        .map_err(|e| e.detail)?;
    assert!(!rep_bad.valid);
    assert_ne!(rep_bad.status_code, 0);

    // 3. enhance_cades succeeds and upgrades signature to CAdES-E-A.
    let enhanced = provider
        .enhance_cades(&sig, CadesLevel::CadesEA)
        .map_err(|e| e.detail)?;
    assert!(enhanced.detached);
    assert_eq!(enhanced.level, CadesLevel::CadesEA);
    assert!(!enhanced.der_bytes.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
