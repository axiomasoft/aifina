//! Structural regression on the VAT subset of the local mirror. Provenance is a release gate.
use aifina_core::ProblemDetails;
use aifina_parser_sandbox::{SandboxedParserHost, resolve_parser_worker_binary};
use aifina_ports::{XsdValidationReport, XsdValidator};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

const VAT: [(&str, &str); 3] = [
    (
        "NO_NDS_1_003_00_05_12_01",
        "51fa40c8d7030f1c1fd7f6f342fb6203d740d416d1fb8369213cd8582325baa2",
    ),
    (
        "NO_NDS.8_1_003_01_05_12_01",
        "5a7f1829d9d340c3529b0f0f91915cc45faed244d74ff1032a49c8bf8bdc1aca",
    ),
    (
        "NO_NDS.9_1_003_03_05_12_01",
        "c8151eb003b30b6029fa56038ad117b06f62360d114d3465f4c3fcea8ba7f21b",
    ),
];

fn class(result: Result<XsdValidationReport, ProblemDetails>, stem: &str) -> String {
    match result {
        Ok(r) => {
            assert_eq!(r.schema_id, stem);
            assert_eq!(r.valid, r.violations.is_empty());
            if r.valid { "valid" } else { "violation" }.into()
        }
        Err(e) => e.code,
    }
}

#[test]
fn mirrored_vat_and_books() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("../../tools/statutory_harness/xsd_mirror");
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("xsd_manifest.lock.json"))?)?;
    let host = SandboxedParserHost::new(
        resolve_parser_worker_binary().ok_or("worker required")?,
        Some(dir.clone()),
    );
    for (stem, digest) in VAT {
        let name = format!("{stem}.xsd");
        let xsd = fs::read(dir.join(&name))?;
        assert_eq!(hex::encode(Sha256::digest(&xsd)), digest);
        assert_eq!(manifest["files"][&name]["sha256"], digest);
        assert!(
            manifest["files"][&name]["source"]
                .as_str()
                .is_some_and(|s| s.ends_with(&name))
        );
        let fixture = root.join("../aifina-ci/tests/filings").join(stem);
        let valid = fs::read_to_string(fixture.join("valid.xml"))?;
        let invalid = fs::read_to_string(fixture.join("invalid.xml"))?;
        let cases = [
            ("valid", valid.as_str(), "valid"),
            ("version", invalid.as_str(), "violation"),
            (
                "truncated",
                valid.trim_end_matches('\n').trim_end_matches("</Файл>"),
                "aifina.parser.xsd_invalid",
            ),
            ("malformed", "<a></b>", "aifina.parser.xsd_invalid"),
            (
                "doctype",
                "<!DOCTYPE a><a/>",
                "aifina.parser.doctype_forbidden",
            ),
            (
                "entity",
                r#"<!DOCTYPE a [<!ENTITY file SYSTEM "file:///unavailable">]><a>&file;</a>"#,
                "aifina.parser.doctype_forbidden",
            ),
        ];
        for (case, xml, expected) in cases {
            let bytes = xml.as_bytes();
            let actual = class(host.validate(bytes, stem), stem);
            eprintln!("{stem} {digest} {case} libxml2={actual}");
            assert_eq!(actual, expected, "{stem} {case}");
            #[cfg(feature = "ci-shadow-uppsala")]
            {
                use aifina_xml_xsd::{transcode::transcode_cp1251_xml, validate_shadow_uppsala};
                // The shadow parser requires UTF-8 schemas. Hash and validate the original first.
                let shadow = class(
                    validate_shadow_uppsala(bytes, &transcode_cp1251_xml(&xsd), stem),
                    stem,
                );
                eprintln!("{stem} {digest} {case} uppsala={shadow}");
                assert_eq!(shadow, expected, "shadow drift {stem} {case}");
            }
        }
    }
    Ok(())
}
