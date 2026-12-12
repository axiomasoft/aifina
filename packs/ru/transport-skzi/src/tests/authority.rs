//! Registry decisions with fixed trusted references and the existing test provider ports.
use super::*;
use crate::{MandateParentRef, MandateRegistryOutcome, TrustedMandateBinding};
use aifina_crypto_gost::streebog_256;
use aifina_ports::{
    CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, FileCustodyPort,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const NOW: i64 = 1_750_000_000_000;
const EXPIRED: i64 = 1_749_945_600_000; // 2025-06-15 00:00:00 UTC
const GUID: &str = "550e8400-e29b-41d4-a716-446655440000";
const XML: &str = r#"<Доверенность ВерсФорм="EMCHD_1">
<СвДов НомДовер="550e8400-e29b-41d4-a716-446655440000" ДатаВыдДовер="2025-01-01" СрокДейст="2025-06-14"/>
<СвДоверит ИННЮЛ="7707083893"/>
<СвУпПред ИННФЛ="770712345678" СНИЛС="11223344595" ДатаРожд="1985-05-12" ФИО="Иванов Иван Иванович"/>
<МашПолн КодПолн="FNS_03" НаимПолн="Подписание налоговой отчетности"/>
</Доверенность>"#;

fn client(status: &'static str) -> Result<CprrMandateClient, ProblemDetails> {
    CprrMandateClient::new(
        CprrGatewayConfig {
            cprr_url: "https://registry.test.invalid/check".into(),
            cprr_tls_pin_sha256: "c".repeat(64),
            schema_id: "EMCHD_1_003".into(),
        },
        Arc::new(MockCprrEgress { status }),
        Arc::new(OkXsd),
        Arc::new(StubCrypto),
    )
}

fn reference(bytes: &[u8]) -> CustodyBlobRef {
    use sha2::{Digest, Sha256};
    CustodyBlobRef(format!(
        "vault://sha256/{}",
        hex::encode(Sha256::digest(bytes))
    ))
}

fn binding() -> TestResult<TrustedMandateBinding> {
    Ok(TrustedMandateBinding {
        id: PrefixedUlid::parse("mch_01J00000000000000000000001")?,
        guid: GUID.into(),
        principal_inn: "7707083893".into(),
        representative_vault_id: PrefixedUlid::parse("vlt_01J00000000000000000000001")?,
        xml: reference(XML.as_bytes()),
        grantor_signature: reference(&streebog_256(XML.as_bytes())),
        authority_code: "FNS_03".into(),
        authority_name: "Подписание налоговой отчетности".into(),
        document_amount: None,
        parents: vec![MandateParentRef {
            guid: "12345678-1234-4123-8123-1234567890ab".into(),
            allows_subdelegation: true,
            authority_codes: vec!["FNS_03".into()],
        }],
    })
}

fn report() -> VerificationReport {
    VerificationReport {
        valid: true,
        status_code: 0,
        cades_level: CadesLevel::CadesXLongType1,
        signer_inn: "770712345678".into(),
        signer_snils: Some("11223344595".into()),
        trusted_tsp_gen_time_ms: Some(EXPIRED - 1),
        min_tsa_cert_not_after_ms: Some(1_900_000_000_000),
        cert_serial_hex: "040506".into(),
        skzi_product: "fixture".into(),
        skzi_version: "1".into(),
    }
}

// Read-only custody fixture. The extra signature was issued over other bytes.
struct Custody;
fn unavailable<T>() -> BoxFuture<'static, Result<T, ProblemDetails>> {
    Box::pin(async {
        Err(ProblemDetails::from_code(
            "aifina.resource.not_found",
            "unavailable fixture",
        ))
    })
}
impl FileCustodyPort for Custody {
    fn get_blob_stream<'a>(
        &'a self,
        org: &'a OrgId,
        id: &'a CustodyBlobRef,
        start: Option<u64>,
        end: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        assert_eq!(org.as_str(), "org_01J00000000000000000000001");
        assert_eq!((start, end), (None, None));
        for data in [
            XML.as_bytes(),
            &streebog_256(XML.as_bytes()),
            &streebog_256(b"<other/>"),
            b"",
        ] {
            if &reference(data) == id {
                let bytes = data.to_vec();
                return Box::pin(async move { Ok(bytes) });
            }
        }
        unavailable()
    }
    fn put_immutable_blob<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a [u8],
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        unavailable()
    }
    fn apply_retention_hold<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a CustodyBlobRef,
        _: CustodyHoldMode,
        _: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        unavailable()
    }
    fn verify_custody_integrity<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        unavailable()
    }
    fn delete_blob<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        unavailable()
    }
}

#[tokio::test]
async fn signer_scope_and_registry_outcomes() -> TestResult {
    let org = OrgId::parse("org_01J00000000000000000000001")?;
    let vault = PrefixedUlid::parse("vlt_01J00000000000000000000001")?;
    assert!(binding()?.matches_signer("7707083893", &vault));
    assert!(!binding()?.matches_signer("7707083894", &vault));
    assert!(!binding()?.matches_signer(
        "7707083893",
        &PrefixedUlid::parse("vlt_01J00000000000000000000002")?
    ));
    let active = client("ACTIVE")?;
    let valid = active
        .check_binding(&org, binding()?, &Custody, &report(), NOW)
        .await?;
    assert_eq!(valid.state_label(), "MCHD_VERIFIED");
    let MandateRegistryOutcome::Valid { verdict, .. } = valid else {
        return Err("last millisecond must be valid".into());
    };
    assert_eq!(verdict.mchd_guid, GUID);
    assert_eq!(verdict.authority_codes, ["FNS_03"]);
    assert_eq!(verdict.valid_to.to_string(), "2025-06-14");
    for (status, expected) in [
        ("REVOKED", "IN_HOLD_MCHD_2007"),
        ("REVOCATION_PENDING", "IN_HOLD_MCHD_2007"),
        ("UNKNOWN", "IN_PENDING_CPRR_RETRY"),
    ] {
        let result = client(status)?
            .check_binding(&org, binding()?, &Custody, &report(), NOW)
            .await?;
        assert_eq!(result.state_label(), expected);
    }
    let expect = [
        ("wrong signature", "Step 3: invalid grantor QES"),
        ("empty signature", "Step 3: invalid grantor QES"),
        ("principal", "Step 4: CPRR 3-tuple mismatch"),
        ("representative", "Step 4: CPRR 3-tuple mismatch"),
        ("guid", "Step 4: CPRR 3-tuple mismatch"),
        ("power", "Step 2: ESNSI mismatch"),
        ("name", "Step 2: ESNSI mismatch"),
        ("parent power", "Step 6: invalid sub-delegation chain"),
        ("delegation", "Step 6: invalid sub-delegation chain"),
        ("cycle", "Step 6: invalid sub-delegation chain"),
        ("signer", "Step 7: signer binding or validity window failed"),
        (
            "expired",
            "Step 7: signer binding or validity window failed",
        ),
    ];
    for (case, detail) in expect {
        let mut b = binding()?;
        let mut r = report();
        match case {
            "wrong signature" => b.grantor_signature = reference(&streebog_256(b"<other/>")),
            "empty signature" => b.grantor_signature = reference(b""),
            "principal" => b.principal_inn = "7707083894".into(),
            "representative" => r.signer_inn = "770712345679".into(),
            "guid" => b.guid = "550e8400-e29b-41d4-a716-446655440001".into(),
            "power" => b.authority_code = "FNS_01".into(),
            "name" => b.authority_name = "Other".into(),
            "parent power" => b.parents[0].authority_codes = vec!["FNS_01".into()],
            "delegation" => b.parents[0].allows_subdelegation = false,
            "cycle" => b.parents[0].guid = GUID.into(),
            "signer" => r.signer_snils = Some("11223344596".into()),
            "expired" => r.trusted_tsp_gen_time_ms = Some(EXPIRED),
            _ => return Err("unknown case".into()),
        }
        let outcome = active.check_binding(&org, b, &Custody, &r, NOW).await?;
        assert_eq!(outcome.state_label(), "IN_HOLD_MCHD_2007", "{case}");
        let MandateRegistryOutcome::Hold { reason, .. } = outcome else {
            return Err(case.into());
        };
        assert_eq!(reason, detail, "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn invalid_report_precedes_registry_and_unavailable_fails_closed() -> TestResult {
    let org = OrgId::parse("org_01J00000000000000000000001")?;
    let client = client("UNKNOWN")?;
    for (valid, status, timestamp, detail) in [
        (false, 0, Some(NOW), "invalid document signature report"),
        (true, 1, Some(NOW), "invalid document signature report"),
        (true, 0, None, "missing trusted TSP signature timestamp"),
    ] {
        let r = VerificationReport {
            valid,
            status_code: status,
            trusted_tsp_gen_time_ms: timestamp,
            ..report()
        };
        let err = client
            .check_binding(&org, binding()?, &Custody, &r, NOW)
            .await
            .expect_err("bad report");
        assert_eq!(err.code, "aifina.skzi.invalid_mandate");
        assert_eq!(err.status, 422);
        assert_eq!(err.detail, detail);
    }
    for (guid, power) in [("invalid", "FNS_03"), (GUID, "")] {
        let b = TrustedMandateBinding {
            guid: guid.into(),
            authority_code: power.into(),
            ..binding()?
        };
        let err = client
            .check_binding(&org, b, &Custody, &report(), NOW)
            .await
            .expect_err("bad scope");
        assert_eq!(err.code, "aifina.skzi.invalid_mandate");
        assert_eq!(err.detail, "invalid mandate identity or scope");
    }
    let err = client
        .verify_mandate(&MandateVerificationRequest {
            org_id: org,
            mandate_id: GUID.into(),
            mandate_payload_bytes: XML.as_bytes().to_vec(),
            mandate_signature_bytes: streebog_256(XML.as_bytes()).to_vec(),
            signer_tax_id: "770712345678".into(),
            principal_tax_id: "7707083893".into(),
            required_authority_codes: vec!["FNS_03".into()],
            evaluated_at_epoch_seconds: 1_750_000_000,
        })
        .await
        .expect_err("unknown registry response");
    assert_eq!(err.code, "aifina.infra.upstream_unavailable");
    assert_eq!(err.status, 503);
    Ok(())
}

#[test]
fn tax_declaration_requires_fresh_single_use_evidence() -> TestResult {
    use crate::mchd_003_validator::{CprrStatus, CprrThreeFieldEvidence, Mchd003ValidationInput};
    let evidence = CprrThreeFieldEvidence {
        mchd_guid: GUID.into(),
        principal_inn: "7707083893".into(),
        representative_inn: "770712345678".into(),
        status: CprrStatus::Active,
        request_id: PrefixedUlid::parse("req_01J00000000000000000000001")?,
        received_at_ms: EXPIRED - 2000,
        revocation_effective_at_ms: None,
        amount_limit: None,
    };
    let grantor = CmsSignature {
        der_bytes: streebog_256(XML.as_bytes()).to_vec(),
        detached: true,
        level: CadesLevel::CadesXLongType1,
    };
    let mut input = Mchd003ValidationInput {
        xml_bytes: XML.as_bytes(),
        schema_id: "EMCHD_1_003",
        grantor_signature: &grantor,
        signer_inn: "770712345678",
        signer_snils: "11223344595",
        required_authority_code: "FNS_03",
        required_authority_name: "Подписание налоговой отчетности",
        t_sig_ms: EXPIRED - 2001,
        now_ms: EXPIRED - 1001,
        request_id: Some(&evidence.request_id),
        document_amount: None,
        is_tax_declaration: true,
        cprr_evidence: Some(&evidence),
        parent_chain: &[],
    };
    let mut claimed = false;
    let mut claim = |id: &PrefixedUlid| {
        assert_eq!(id.as_str(), "req_01J00000000000000000000001");
        Ok(!std::mem::replace(&mut claimed, true))
    };
    let valid = crate::validate_mchd_003(&input, &OkXsd, &StubCrypto, &mut claim)?;
    assert_eq!(valid.mchd_guid, GUID);
    let replay =
        crate::validate_mchd_003(&input, &OkXsd, &StubCrypto, &mut claim).expect_err("single use");
    assert_eq!(replay.code, "aifina.edo.mchd_invalid_or_revoked");
    assert_eq!(replay.detail, "Step 5: CPRR request was already consumed");
    input.now_ms = EXPIRED - 1000;
    let stale = crate::validate_mchd_003(&input, &OkXsd, &StubCrypto, &mut claim)
        .expect_err("one second old");
    assert_eq!(stale.code, "aifina.infra.upstream_unavailable");
    assert_eq!(stale.status, 503);
    assert_eq!(stale.detail, "A fresh matching CPRR lookup is required");
    Ok(())
}
