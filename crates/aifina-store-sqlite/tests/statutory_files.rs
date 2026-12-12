//! Signed aggregate mapping and independent VAT mirror diagnostics.
use aifina_ports::XsdValidator;
use aifina_tax::{
    adapters::dispatch::{InstallRequest, PackHost},
    application::trust::TrustState,
};
use aifina_tax_host::{CountryPackHost, TaxPackHost};
use sha2::{Digest, Sha256};
type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn statutory_stream_schema_inventory() -> TestResult {
    use aifina_tax_host::atcp_archive::validate_schema;
    use std::{fs, path::Path};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let release = aifina_testkit::vat_scenario::fixtures::build_ru_vat_release(1_750_000_000)?;
    let req: InstallRequest = serde_json::from_value(release.request)?;
    let archive = CountryPackHost.archive(&req)?;
    let trust = TrustState::from_anchor(&release.root)?;
    let unsigned = trust
        .verify(
            &req.metadata,
            1_750_000_000_000,
            0,
            &req.target,
            &archive.bytes,
            &archive.manifest,
            &[],
        )
        .err()
        .ok_or("unsigned archive accepted")?;
    assert_eq!(unsigned.code, "aifina.tax.tuf_invalid");
    assert_eq!(unsigned.status, 422);
    trust.verify(
        &req.metadata,
        1_750_000_000_000,
        0,
        &req.target,
        &archive.bytes,
        &archive.manifest,
        &archive.signature,
    )?;
    let calendar =
        aifina_tax::domain::calendar::JurisdictionCalendar::from_archive_files(&archive.files)?;
    let missing = calendar
        .is_business_day(aifina_core::BusinessDate::parse("2026-12-26")?)
        .expect_err("no signed dates in this release")
        .problem();
    assert_eq!(missing.code, "aifina.tax.calendar_error");
    assert_eq!(
        missing.detail,
        "missing calendar_2026.json for calendar calculation"
    );
    let (manifest, data) = archive.parse()?;
    let form = &data.forms["KND1151001"];
    assert_eq!(form.version, "5.12");
    let mut host = TaxPackHost::from_verified_source(
        archive.module.as_deref().ok_or("missing guest")?,
        manifest
            .wasm_module_sha256
            .as_deref()
            .ok_or("unsigned guest")?,
        "org_01J00000000000000000000001",
        1000,
    )?;
    let legacy = "schemas/knd1151001_5_12.xsd";
    assert_eq!(form.schema, legacy);
    let xsd = data.schemas[legacy].as_str();
    assert_eq!(
        hex::encode(Sha256::digest(xsd.as_bytes())),
        "9976af84b375f3262025e5e1c22d45fb9076269d52c2f88eebcecf82320f8460"
    );
    let xml = host.compile_filing(
        "KND1151001",
        "5.12",
        "2026-Q1",
        &[("total".into(), -150)],
        r#"{"input":{"rows":[1,2]}}"#,
    )?;
    assert_eq!(xml,br#"<?xml version="1.0" encoding="UTF-8"?><VatReturn form="KND1151001" version="5.12" period="2026-Q1" rows="2"><Box code="total" minor="-150"/></VatReturn>"#);
    validate_schema(legacy, xsd, &xml)?;
    for (bad, code) in [
        (&xml[..xml.len() - 1], "aifina.parser.xsd_invalid"),
        (b"<x>\0</x>".as_slice(), "aifina.parser.doctype_forbidden"),
        (
            b"<VatReturn/>".as_slice(),
            "aifina.tax.xsd_validation_failed",
        ),
    ] {
        let err = validate_schema(legacy, xsd, bad).expect_err("invalid XML");
        assert_eq!(err.code, code, "{}", err.detail);
    }
    let wrong = host
        .compile_filing("KND1151001", "5.11", "2026-Q1", &[], "{}")
        .expect_err("wrong version");
    assert_eq!(wrong.code, "aifina.tax.component_failed");
    assert_eq!(
        wrong.detail,
        "unsupported declaration KND or format version"
    );
    let dir = root.join("tools/statutory_harness/xsd_mirror");
    let lock: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("xsd_manifest.lock.json"))?)?;
    let worker =
        aifina_parser_sandbox::resolve_parser_worker_binary().ok_or("missing parser worker")?;
    let sandbox = aifina_parser_sandbox::SandboxedParserHost::new(worker, Some(dir.to_owned()));
    // Diagnostic only. The mirror has no signed binding to these three outputs.
    for (section, name, sha, output_sha) in [
        (
            "main",
            "NO_NDS_1_003_00_05_12_01.xsd",
            "51fa40c8d7030f1c1fd7f6f342fb6203d740d416d1fb8369213cd8582325baa2",
            "7848c602e7964e59513b4b3bf749c7c6c408ed70a4c70410cfad2fc691be0388",
        ),
        (
            "NO_NDS.81",
            "NO_NDS.8_1_003_01_05_12_01.xsd",
            "5a7f1829d9d340c3529b0f0f91915cc45faed244d74ff1032a49c8bf8bdc1aca",
            "516a4139ceeaf3619933ee4274ded632aa0e71fe93882a50bc9c74138c452946",
        ),
        (
            "NO_NDS.91",
            "NO_NDS.9_1_003_03_05_12_01.xsd",
            "c8151eb003b30b6029fa56038ad117b06f62360d114d3465f4c3fcea8ba7f21b",
            "d676e5982ea60279fd2f6c3ff49683387615e11b48458440dbdcad1959c63eca",
        ),
    ] {
        let raw = fs::read(dir.join(name))?;
        assert_eq!(hex::encode(Sha256::digest(&raw)), sha);
        assert_eq!(lock["files"][name]["sha256"], sha);
        let id = name.strip_suffix(".xsd").ok_or("schema extension")?;
        let rows = if section == "main" {
            "[]".to_owned()
        } else {
            r#"[{"invoiceDate":"2026-03-31","invoiceNumber":"A0","vat":{"currency":"RUB","minor":"150"}}]"#.to_owned()
        };
        let mut bytes = Vec::new();
        host.stream_return(
            "1151001",
            "5.12",
            "2026-Q1",
            "{}",
            &[],
            [(section, rows.as_str())],
            |part| {
                bytes.extend_from_slice(part);
                Ok(())
            },
        )?;
        assert_eq!(hex::encode(Sha256::digest(&bytes)), output_sha);
        let report = sandbox.validate(&bytes, id)?;
        assert_eq!(report.engine, aifina_xml_xsd::Libxml2XsdValidator::ENGINE);
        if !report.valid {
            // Differentiate the known missing file identity from malformed output or an unusable schema.
            let violation = report
                .violations
                .first()
                .ok_or("missing schema diagnosis")?;
            assert_eq!(violation.code, 1868);
            assert!(violation.message.contains("ИдФайл"));
        }
        assert_eq!(report.schema_id, id);
        eprintln!(
            "OPEN {section} sha256={output_sha} mirror={name} valid={} first={:?}",
            report.valid,
            report.violations.first()
        );
    }
    Ok(())
}
