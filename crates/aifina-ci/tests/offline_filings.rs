//! Structural filing checks against the pinned raw mirror.
use aifina_ci::{CiError, discover_repo_root, statutory_gate::validate_filing};
use sha2::{Digest, Sha256};
const SCHEMAS: [&str; 8] = [
    "NO_NDFL6.2_1_231_00_05_05_01",
    "NO_NDS.8_1_003_01_05_12_01",
    "NO_NDS.9_1_003_03_05_12_01",
    "NO_NDS_1_003_00_05_12_01",
    "NO_RASCHSV_1_162_00_05_08_02",
    "NO_USN_1_030_00_05_09_01",
    "ON_NSCHFDOPPR_1_997_01_05_03_02",
    "UT_UVISCHSUMNAL_1_263_00_05_03_01",
];
#[test]
fn mirrored_filing_pairs() -> Result<(), Box<dyn std::error::Error>> {
    let repo = discover_repo_root()?;
    let dir = repo.join("tools/statutory_harness");
    let index = include_bytes!("filings/index.jcs.json");
    aifina_core::scan_json_strict(index)?;
    let hashes: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> =
        serde_json::from_slice(index)?;
    assert_eq!(aifina_core::canonicalize_jcs_bytes(&hashes)?, index);
    assert_eq!(hashes.len(), SCHEMAS.len());
    for stem in SCHEMAS {
        let path = repo.join("crates/aifina-ci/tests/filings").join(stem);
        let schema = format!("{stem}.xsd");
        assert_eq!(hashes[stem].len(), 2);
        let sample = |kind: &str| -> std::io::Result<Vec<u8>> {
            let bytes = std::fs::read(path.join(format!("{kind}.xml")))?;
            assert_eq!(hex::encode(Sha256::digest(&bytes)), hashes[stem][kind]);
            Ok(bytes)
        };
        validate_filing(&dir, &schema, &sample("valid")?)?;
        let err = validate_filing(&dir, &schema, &sample("invalid")?).expect_err("wrong revision");
        assert!(
            matches!(err,CiError::Gate(ref msg) if msg==&format!("schema violation for {stem}")),
            "{err}"
        );
    }
    Ok(())
}
#[test]
fn unsafe_or_malformed_filings_are_distinct_from_schema_refusals() -> Result<(), CiError> {
    let dir = discover_repo_root()?.join("tools/statutory_harness");
    let file = "NO_NDS_1_003_00_05_12_01.xsd";
    for (schema, xml, reason) in [
        ("../file.xsd", b"<x/>".as_slice(), "unlisted filing schema"),
        (
            file,
            include_bytes!("filings/NO_USN_1_030_00_05_09_01/valid.xml").as_slice(),
            "schema violation for NO_NDS_1_003_00_05_12_01",
        ),
        (file, b"<x>\xff</x>", "aifina.parser.xsd_invalid"),
        (
            file,
            b"<x xsi:schemaLocation='https://invalid.example/a'/>",
            "external schema reference",
        ),
        (file, b"<!DOCTYPE x><x/>", "aifina.parser.doctype_forbidden"),
        (
            file,
            b"<!ENTITY x 'test'><x/>",
            "aifina.parser.doctype_forbidden",
        ),
    ] {
        let err = validate_filing(&dir, schema, xml).expect_err("unsafe input");
        assert!(
            matches!(err,CiError::Gate(ref msg) if msg.starts_with(reason)),
            "{err}"
        );
    }
    Ok(())
}
