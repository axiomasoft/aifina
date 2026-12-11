use super::*;
use aifina_core::{CurrencyCode, canonicalize_jcs_string};
use aifina_ports::{
    CmsMetadata, HumanActorProof, SignRequest, VerificationReport, XsdValidationReport,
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
fn ukep_mchd_003_seven_step_and_replay_guard_test() -> Result<(), String> {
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
    let money = |minor, ccy| Money::new(minor, CurrencyCode::parse(ccy)?);
    let limit = money(1250050, "RUB").map_err(|e| e.to_string())?;
    assert_eq!(
        canonicalize_jcs_string(&limit).map_err(|e| e.to_string())?,
        r#"{"currency":"RUB","minor":"1250050"}"#
    );
    let cprr_ok = CprrThreeFieldEvidence {
        mchd_guid: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        principal_inn: "7707083893".to_owned(),
        representative_inn: "770712345678".to_owned(),
        status: CprrStatus::Active,
        request_id: PrefixedUlid::generate("req").map_err(|e| e.to_string())?,
        received_at_ms: 1_775_001_600_000,
        revocation_effective_at_ms: None,
        amount_limit: Some(limit),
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
        t_sig_ms: signing_date
            .to_utc_midnight_ms()
            .map_err(|e| e.to_string())?,
        now_ms: cprr_ok.received_at_ms + 120_000,
        request_id: Some(&cprr_ok.request_id),
        document_amount: Some(limit),
        is_tax_declaration: false,
        cprr_evidence: Some(&cprr_ok),
        parent_chain: &[],
    };

    // 1. Happy path -> VALID.
    let verdict = validate_mchd_003(&base_input, &xsd_ok, &crypto_ok, &mut |_| Ok(true))
        .map_err(|e| e.detail)?;
    assert_eq!(verdict.mchd_guid, "550e8400-e29b-41d4-a716-446655440000");
    assert_eq!(verdict.authority_codes, vec!["FNS_03".to_owned()]);

    let mut consumed = std::collections::BTreeSet::new();
    let mut claim = |id: &PrefixedUlid| Ok(consumed.insert(id.clone()));
    let validate =
        |i: &Mchd003ValidationInput<'_>,
         guard: &mut dyn FnMut(&PrefixedUlid) -> Result<bool, ProblemDetails>| {
            validate_mchd_003(i, &xsd_ok, &crypto_ok, guard)
        };
    validate(&base_input, &mut claim).map_err(|e| e.detail)?;
    assert!(validate(&base_input, &mut claim).is_err());
    let fresh = CprrThreeFieldEvidence {
        request_id: PrefixedUlid::generate("req").map_err(|e| e.to_string())?,
        ..cprr_ok.clone()
    };
    let mut next = Mchd003ValidationInput {
        cprr_evidence: Some(&fresh),
        ..base_input.clone()
    };
    assert!(validate(&next, &mut claim).is_err());
    next.request_id = Some(&fresh.request_id);
    validate(&next, &mut claim).map_err(|e| e.detail)?;
    for amount in [money(limit.minor + 1, "RUB"), money(1, "USD")] {
        let over = Mchd003ValidationInput {
            document_amount: Some(amount.map_err(|e| e.to_string())?),
            ..base_input.clone()
        };
        assert!(validate(&over, &mut |_| Ok(true)).is_err());
    }
    for mismatch in [
        CprrThreeFieldEvidence {
            mchd_guid: "other".into(),
            ..cprr_ok.clone()
        },
        CprrThreeFieldEvidence {
            principal_inn: "other".into(),
            ..cprr_ok.clone()
        },
        CprrThreeFieldEvidence {
            representative_inn: "other".into(),
            ..cprr_ok.clone()
        },
    ] {
        let wrong = Mchd003ValidationInput {
            cprr_evidence: Some(&mismatch),
            ..base_input.clone()
        };
        assert!(validate(&wrong, &mut |_| Ok(true)).is_err());
    }

    // 2. Step 1: Legacy version `002` rejected.
    let legacy_xml = valid_xml_str.replace("EMCHD_1", "002");
    let mut legacy_in = base_input.clone();
    legacy_in.xml_bytes = legacy_xml.as_bytes();
    assert!(validate_mchd_003(&legacy_in, &xsd_ok, &crypto_ok, &mut |_| Ok(true)).is_err());

    // 3. Step 2: ESNSI name mismatch rejected (Order FNS 1001 requires exact (code, name) pair).
    let mut bad_esnsi = base_input.clone();
    bad_esnsi.required_authority_name = "Неверное наименование";
    assert!(validate_mchd_003(&bad_esnsi, &xsd_ok, &crypto_ok, &mut |_| Ok(true)).is_err());

    // 4. Step 3: Non-archival CAdES-BES grantor signature rejected.
    let crypto_bes = StubCrypto {
        valid: true,
        level: CadesLevel::CadesBes,
    };
    assert!(validate_mchd_003(&base_input, &xsd_ok, &crypto_bes, &mut |_| Ok(true)).is_err());

    // 5. Step 4: Missing CPRR evidence -> fail-closed 503.
    let mut no_cprr = base_input.clone();
    no_cprr.cprr_evidence = None;
    let err_503 = validate_mchd_003(&no_cprr, &xsd_ok, &crypto_ok, &mut |_| Ok(true))
        .err()
        .ok_or_else(|| "missing CPRR must fail with 503".to_owned())?;
    assert_eq!(err_503.status, 503);

    // 6. Step 4b: Tax declaration requires online CPRR (`TTL = 0`), cached 120s -> 503.
    let mut tax_cached = base_input.clone();
    tax_cached.is_tax_declaration = true;
    let err_tax = validate_mchd_003(&tax_cached, &xsd_ok, &crypto_ok, &mut |_| Ok(true))
        .err()
        .ok_or_else(|| "cached CPRR on tax declaration must fail with 503".to_owned())?;
    assert_eq!(err_tax.status, 503);

    // 7. Step 5: Revoked AFTER signing_date -> VALID; revoked ON signing_date -> REJECTED.
    let cprr_rev_after = CprrThreeFieldEvidence {
        status: CprrStatus::Revoked,
        revocation_effective_at_ms: Some(base_input.t_sig_ms + 1),
        ..cprr_ok.clone()
    };
    let mut rev_after_in = base_input.clone();
    rev_after_in.cprr_evidence = Some(&cprr_rev_after);
    validate_mchd_003(&rev_after_in, &xsd_ok, &crypto_ok, &mut |_| Ok(true))
        .map_err(|e| e.detail)?;

    rev_after_in.request_id = None;
    rev_after_in.now_ms += 86_400_000;
    for _ in 0..2 {
        validate(&rev_after_in, &mut |_| {
            Err(rej("persistent evidence must not consume a lookup"))
        })
        .map_err(|e| e.detail)?;
    }
    let cprr_rev_on = CprrThreeFieldEvidence {
        status: CprrStatus::Revoked,
        revocation_effective_at_ms: Some(base_input.t_sig_ms),
        ..cprr_ok.clone()
    };
    let mut rev_on_in = base_input.clone();
    rev_on_in.cprr_evidence = Some(&cprr_rev_on);
    assert!(validate_mchd_003(&rev_on_in, &xsd_ok, &crypto_ok, &mut |_| Ok(true)).is_err());

    // 8. Step 6: Valid sub-delegation passes; depth > 8 rejected.
    let parent_ok = MchdParentLink {
        guid: "parent-1".to_owned(),
        allows_subdelegation: true,
        authority_codes: vec!["FNS_03".to_owned()],
    };
    let mut with_parent = base_input.clone();
    let chain_1 = vec![parent_ok.clone()];
    with_parent.parent_chain = &chain_1;
    validate_mchd_003(&with_parent, &xsd_ok, &crypto_ok, &mut |_| Ok(true))
        .map_err(|e| e.detail)?;

    let chain_9 = vec![parent_ok; 9];
    let mut too_deep = base_input.clone();
    too_deep.parent_chain = &chain_9;
    assert!(validate_mchd_003(&too_deep, &xsd_ok, &crypto_ok, &mut |_| Ok(true)).is_err());

    // 9. Step 7: Signer SNILS mismatch & out-of-window signing_date rejected.
    let mut wrong_snils = base_input.clone();
    wrong_snils.signer_snils = "99999999999";
    assert!(validate_mchd_003(&wrong_snils, &xsd_ok, &crypto_ok, &mut |_| Ok(true)).is_err());

    let mut expired_in = base_input;
    expired_in.t_sig_ms = BusinessDate::parse("2027-01-01")
        .and_then(BusinessDate::to_utc_midnight_ms)
        .map_err(|e| e.to_string())?;
    expired_in.now_ms = expired_in.t_sig_ms;
    let latest = CprrThreeFieldEvidence {
        received_at_ms: expired_in.t_sig_ms,
        ..cprr_ok.clone()
    };
    expired_in.cprr_evidence = Some(&latest);
    assert!(validate_mchd_003(&expired_in, &xsd_ok, &crypto_ok, &mut |_| Ok(true)).is_err());

    Ok(())
}
