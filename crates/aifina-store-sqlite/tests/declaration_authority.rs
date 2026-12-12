//! Filing profile and registry decisions, independent of the availability of a certified device.
use aifina_core::{PrefixedUlid, ProblemDetails};
use aifina_crypto_gost::{
    CprrStatus, CprrThreeFieldEvidence, Mchd003ValidationInput, MchdParentLink,
};
use aifina_parser_sandbox::{SandboxedParserHost, resolve_parser_worker_binary};
use aifina_ports::*;
use aifina_store_sqlite::engines::{
    mchd_003_validator::validate_mchd_003, tks::authority::validate_vat_recipient,
};
use encoding_rs::WINDOWS_1251;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn filing_encoding_and_recipient() -> TestResult {
    let source=include_str!("../../aifina-ci/tests/filings/NO_NDS_1_003_00_05_12_01/valid.xml")
        .replace("UTF-8","windows-1251")
        .replace("ИдФайл=\"1\"","ИдФайл=\"NO_NDS_1111_1111_1111111111111111111_20260401_12345678-1234-4123-8123-1234567890ab\"")
        .replace("СумУплНП ","СумУплНП КБК=\"12345678901234567890\" ");
    let cp = |s: &str| WINDOWS_1251.encode(s).0.into_owned();
    assert_eq!(
        validate_vat_recipient(&cp(&source), "1111")?,
        ("1111111111".into(), true)
    );
    let worker = SandboxedParserHost::new(
        resolve_parser_worker_binary().ok_or("worker")?,
        Some(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tools/statutory_harness/xsd_mirror"),
        ),
    );
    let stem = "NO_NDS_1_003_00_05_12_01";
    let report = worker.validate(&cp(&source), stem)?;
    assert!(report.valid, "{:?}", report.violations);
    for (from, to, office) in [
        ("NO_NDS_", "broken", "1111"),
        ("12345678901234567890", "1234567890123456789", "1111"),
        ("windows-1251", "UTF-8", "1111"),
        ("КодНО=\"1111\"", "КодНО=\"2222\"", "1111"),
        ("1151001", "1151002", "1111"),
        ("</Файл>", "", "1111"),
        ("<Файл", "<!DOCTYPE Файл><Файл", "1111"),
        ("Тест", "Тест", "2222"),
    ] {
        let bytes = cp(&source.replace(from, to));
        let e = validate_vat_recipient(&bytes, office)
            .err()
            .ok_or("wrong profile")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.tax.invalid_input")
        );
    }
    Ok(())
}

const GRANT:&[u8]=r#"<Доверенность ВерсФорм="003">
<СвДов НомДовер="550e8400-e29b-41d4-a716-446655440000" ДатаВыдДовер="2026-01-01" СрокДейст="2026-12-31"/>
<СвДоверит ИННЮЛ="7707083893"/>
<СвУпПред ИННФЛ="770712345678" СНИЛС="11223344595" ДатаРожд="1985-05-12" ФИО="Тест"/>
<МашПолн КодПолн="FNS_03" НаимПолн="Подписание налоговой отчетности"/>
</Доверенность>"#.as_bytes();

// Simulate individual provider verdicts only. This is not a certified signature attestation.
struct Factors;
impl XsdValidator for Factors {
    fn validate(&self, b: &[u8], id: &str) -> Result<XsdValidationReport, ProblemDetails> {
        Ok(XsdValidationReport {
            valid: id == "EMCHD_1_003" && b == GRANT,
            schema_id: id.into(),
            engine: "fixture".into(),
            elapsed_ms: 0,
            violations: vec![],
        })
    }
}
impl CryptoProvider for Factors {
    fn verify_detached(
        &self,
        b: &[u8],
        s: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        Ok(VerificationReport {
            valid: b == GRANT && s.der_bytes == b"grantor",
            status_code: 0,
            cades_level: s.level,
            signer_inn: "7707083893".into(),
            cert_serial_hex: "01".into(),
            signer_snils: None,
            trusted_tsp_gen_time_ms: None,
            min_tsa_cert_not_after_ms: None,
            skzi_product: "fixture".into(),
            skzi_version: "1".into(),
        })
    }
    fn sign_detached(
        &self,
        _: SignRequest,
        _: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        Err(aifina_store_sqlite::engines::ukep::unavailable())
    }
    fn inspect_cms_metadata(&self, _: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        Err(aifina_store_sqlite::engines::ukep::unavailable())
    }
    fn enhance_cades(
        &self,
        _: &CmsSignature,
        _: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        Err(aifina_store_sqlite::engines::ukep::unavailable())
    }
}

#[test]
fn current_registry_and_non_reusable_request() -> TestResult {
    const DENY: &str = "aifina.edo.mchd_invalid_or_revoked";
    const OFFLINE: &str = "aifina.infra.upstream_unavailable";
    const NOW: i64 = 1_798_761_599_999;
    let request = PrefixedUlid::generate("req")?;
    let mut claimed = std::collections::BTreeSet::new();
    for (case, status, code) in [
        ("pending", 422, DENY),
        ("revoked", 422, DENY),
        ("revoked-after-signing", 422, DENY),
        ("expired-at-signing", 422, DENY),
        ("expired-at-send", 422, DENY),
        ("future", 422, DENY),
        ("parent", 422, DENY),
        ("cycle", 422, DENY),
        ("power", 422, DENY),
        ("signer", 422, DENY),
        ("principal", 422, DENY),
        ("grantor", 422, DENY),
        ("format", 422, DENY),
        ("unavailable", 503, OFFLINE),
        ("stale", 503, OFFLINE),
        ("other-request", 503, OFFLINE),
        ("current", 200, ""),
        ("reuse", 422, DENY),
    ] {
        let now = if case.starts_with("expired") {
            NOW + 1
        } else {
            NOW
        };
        let evidence = CprrThreeFieldEvidence {
            mchd_guid: "550e8400-e29b-41d4-a716-446655440000".into(),
            principal_inn: if case == "principal" {
                "7700000000"
            } else {
                "7707083893"
            }
            .into(),
            representative_inn: "770712345678".into(),
            status: match case {
                "pending" => CprrStatus::RevocationPending,
                "revoked" | "revoked-after-signing" => CprrStatus::Revoked,
                _ => CprrStatus::Active,
            },
            request_id: if case == "other-request" {
                PrefixedUlid::generate("req")?
            } else {
                request.to_owned()
            },
            received_at_ms: match case {
                "stale" => now - 1000,
                "current" | "reuse" => now - 999,
                _ => now,
            },
            revocation_effective_at_ms: match case {
                "revoked" => Some(now - 3000),
                "revoked-after-signing" => Some(now - 1),
                _ => None,
            },
            amount_limit: None,
        };
        let parent = MchdParentLink {
            guid: if case == "cycle" {
                evidence.mchd_guid.to_owned()
            } else {
                "12345678-1234-4123-8123-1234567890ab".into()
            },
            allows_subdelegation: case != "parent",
            authority_codes: vec!["FNS_03".into()],
        };
        let sig = CmsSignature {
            level: CadesLevel::CadesXLongType1,
            detached: true,
            der_bytes: if case == "grantor" {
                vec![1]
            } else {
                b"grantor".to_vec()
            },
        };
        let input = Mchd003ValidationInput {
            xml_bytes: GRANT,
            schema_id: if case == "format" {
                "FNS_5_03"
            } else {
                "EMCHD_1_003"
            },
            grantor_signature: &sig,
            signer_inn: if case == "signer" {
                "000000000000"
            } else {
                "770712345678"
            },
            signer_snils: "11223344595",
            required_authority_code: if case == "power" { "OTHER" } else { "FNS_03" },
            required_authority_name: "Подписание налоговой отчетности",
            t_sig_ms: match case {
                "expired-at-signing" => now,
                "future" => now + 1,
                _ => now - 2000,
            },
            now_ms: now,
            request_id: Some(&request),
            document_amount: None,
            is_tax_declaration: true,
            cprr_evidence: (case != "unavailable").then_some(&evidence),
            parent_chain: &[parent],
        };
        let result = validate_mchd_003(&input, &Factors, &Factors, &mut |id| {
            Ok(claimed.insert(id.to_owned()))
        });
        if case == "current" {
            let verdict = result?;
            assert_eq!(verdict.authority_codes, ["FNS_03"]);
            assert_eq!(verdict.valid_to.to_string(), "2026-12-31");
        } else {
            let e = result.err().ok_or(case)?;
            assert_eq!((e.status, e.code.as_str()), (status, code), "{case}");
        }
    }
    assert_eq!(claimed.len(), 1);
    Ok(())
}
