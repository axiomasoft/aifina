//! Independent expectations for verified private members and canonical imports.
use aifina_core::{CurrencyCode, PrefixedUlid, canonicalize_jcs_bytes};
use aifina_migration::ingest::*;
use aifina_testkit::extractor_archive::{afmig, archive};
use aifina_xml_xsd::{AfmigUnpackPolicy, XmlXsdError, unpack_afmig_bytes};
use serde_json::{Value, json};
use std::io::{Cursor, Read};

type Error = Box<dyn std::error::Error>;
const ORG: &str = "org_01J00000000000000000000000";
const PRIVATE: &str = "pii/06_hr_pii_subjects.jsonl";
const ROLE: &str = "SUBLEDGER_06B_HR_PII_SUBJECTS";

fn reject(bytes: &[u8], code: i32, expected: &str) -> Result<(), Error> {
    let err = AfmigAdapter { archive: bytes }
        .normalize(&PrefixedUlid::parse(ORG)?)
        .err()
        .ok_or("unexpected acceptance")?;
    for token in ["passport", "0000 000000", "Private Name", "MODIFIED"] {
        assert!(!err.to_string().contains(token) && !format!("{err:?}").contains(token));
    }
    assert_eq!(err.ffi_status_code(), code);
    match err {
        XmlXsdError::AfmigContainerInvalid(s) | XmlXsdError::ZipBombOrPathTraversal(s) => {
            assert_eq!(s, expected)
        }
        _ => return Err("unexpected diagnostic".into()),
    }
    Ok(())
}

#[test]
fn extractor_status_and_integrity_precedence() -> Result<(), Error> {
    for (status, tamper, missing, reason) in [
        (
            "UNIMPLEMENTED_ADAPTER",
            false,
            false,
            "MIG_SUBLEDGER_MISSING",
        ),
        ("NOT_APPLICABLE", false, false, "MIG_SUBLEDGER_MISSING"),
        (
            "EXTRACTED",
            false,
            true,
            "manifest violates extraction-manifest.v1.schema.json",
        ),
        (
            "UNKNOWN",
            false,
            false,
            "manifest violates extraction-manifest.v1.schema.json",
        ),
        (
            "EXTRACTED",
            true,
            false,
            "SHA-256 mismatch for 'pii/06_hr_pii_subjects.jsonl': expected c6183fcf693504180de96642f69b1332510c85bd94919334f462c85d10889db2, got dff5ef1abefca8f38057789dd40244da9f66e2a24505f92c0fa4a5f31fc9ea61",
        ),
    ] {
        reject(&afmig(status, tamper, missing)?, 61, reason)?;
    }
    Ok(())
}

// Preserve the testkit's original payload bytes unless the case explicitly changes a member.
fn fixture(edit: impl FnOnce(&mut Value, &mut Vec<(String, Vec<u8>)>)) -> Result<Vec<u8>, Error> {
    let mut zip = zip::ZipArchive::new(Cursor::new(afmig("EXTRACTED", false, false)?))?;
    let mut files = Vec::new();
    let mut manifest: Value = serde_json::from_reader(zip.by_name("manifest.json")?)?;
    for index in 0..zip.len() {
        let mut file = zip.by_index(index)?;
        let name = file.name()?.into_owned();
        if name != "manifest.json" {
            let mut data = Vec::new();
            file.read_to_end(&mut data)?;
            files.push((name, data));
        }
    }
    edit(&mut manifest, &mut files);
    files.push(("manifest.json".into(), canonicalize_jcs_bytes(&manifest)?));
    archive(
        &files
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
            .collect::<Vec<_>>(),
    )
}

#[test]
fn private_inventory_must_match_verified_bytes() -> Result<(), Error> {
    let bytes = afmig("EXTRACTED", false, false)?;
    let report = unpack_afmig_bytes(&bytes, &AfmigUnpackPolicy::default())?;
    assert_eq!(report.entry_count, 12);
    assert_eq!(report.chunks.len(), 11);
    let member = report
        .chunks
        .iter()
        .find(|c| c.path == PRIVATE)
        .ok_or("missing private member")?;
    assert_eq!(
        (member.record_count, member.bytes, member.sha256.as_str()),
        (
            1,
            27,
            "c6183fcf693504180de96642f69b1332510c85bd94919334f462c85d10889db2"
        )
    );
    for (key, value, reason) in [
        (
            "row_count",
            json!(0),
            "row count mismatch for 'pii/06_hr_pii_subjects.jsonl': expected 0, got 1",
        ),
        (
            "row_count",
            json!(2),
            "row count mismatch for 'pii/06_hr_pii_subjects.jsonl': expected 2, got 1",
        ),
        (
            "uncompressed_bytes",
            json!(28),
            "byte length mismatch for 'pii/06_hr_pii_subjects.jsonl': expected 28, got 27",
        ),
        ("role", json!("NSI_ITEMS"), "invalid PII route"),
        (
            "adapter_status",
            json!("NOT_APPLICABLE"),
            "inactive adapter declares nonempty data",
        ),
        (
            "adapter_status",
            json!("UNIMPLEMENTED_ADAPTER"),
            "inactive adapter declares nonempty data",
        ),
        (
            "sha256",
            json!("invalid"),
            "invalid sha256 hex digest for 'pii/06_hr_pii_subjects.jsonl' in manifest.json (expected 64 hex chars)",
        ),
        (
            "archive_path",
            json!("nsi/items.jsonl"),
            "duplicate file entry 'nsi/items.jsonl' in manifest.json",
        ),
    ] {
        let bytes = fixture(|manifest, _| manifest["files"][2][key] = value)?;
        reject(&bytes, 61, reason)?;
    }
    let bytes = fixture(|manifest, _| {
        manifest["files"][2]["sha256"].take();
    })?;
    reject(
        &bytes,
        61,
        "manifest file 'pii/06_hr_pii_subjects.jsonl' must declare a valid 64-hex sha256 or blake3 digest",
    )?;
    let bytes = fixture(|manifest, _| manifest["files"][1]["role"] = json!(ROLE))?;
    reject(&bytes, 61, "invalid PII route")?;
    let bytes = fixture(|_, files| files.retain(|(name, _)| name != PRIVATE))?;
    reject(
        &bytes,
        61,
        "manifest declares missing file 'pii/06_hr_pii_subjects.jsonl'",
    )?;
    let bytes = fixture(|_, files| files.push(("extra.jsonl".into(), vec![])))?;
    reject(
        &bytes,
        61,
        "archive contains undeclared file 'extra.jsonl' not listed in manifest.json",
    )?;
    Ok(())
}

#[test]
fn invalid_names_and_repeated_members_fail_before_manifest_read() -> Result<(), Error> {
    for (name, reason) in [
        ("../x", "path traversal '..' forbidden in entry '../x'"),
        ("/x", "leading path separator forbidden in entry '/x'"),
        ("C:x", "drive prefix forbidden in entry 'C:x'"),
        ("a\\x", "forbidden separator or NUL byte in entry 'a\\x'"),
    ] {
        reject(&archive(&[(name, b"x")])?, 30, reason)?;
    }
    // ZipWriter rejects duplicate names. Give both local and central records the same name.
    let mut bytes = archive(&[("a.jsonl", b"{}"), ("b.jsonl", b"{}")])?;
    for offset in 0..=bytes.len() - 7 {
        if &bytes[offset..offset + 7] == b"b.jsonl" {
            bytes[offset] = b'a';
        }
    }
    reject(&bytes, 30, "duplicate archive entry name")?;
    Ok(())
}

#[test]
fn field_order_preserves_exact_org_scoped_projection() -> Result<(), Error> {
    for (org, hash) in [
        (
            ORG,
            "19ccd1bdf0b22ceeb577e92e18f7f0938ed05408bc0aad327ad251d9bf436f1b",
        ),
        (
            "org_01J00000000000000000000001",
            "c23e4a8fe6421c74a2be24944a772da636d65784fddf3d6e964cc5ceb15dadbf",
        ),
    ] {
        for fields in [
            "<Ref>456</Ref><Currency>RUB</Currency><Amount>123.45</Amount>",
            "<Amount>123.45</Amount><Currency>RUB</Currency><Ref>456</Ref>",
        ] {
            let xml = format!(
                "<Message FormatVersion='1.10'><Body><Document.Sale>{fields}</Document.Sale></Body></Message>"
            );
            let out = EnterpriseDataAdapter {
                xml: xml.as_bytes(),
                currency: CurrencyCode::USD,
                topology: DonorTopology::AccountingSingle,
            }
            .normalize(&PrefixedUlid::parse(org)?)?;
            let [batch] = out.batches.as_slice() else {
                return Err("expected one batch".into());
            };
            let [row] = batch.rows() else {
                return Err("expected one row".into());
            };
            assert_eq!(row.dedup_hash, hash);
            let expected = format!(
                r#"{{"amount":{{"currency":"RUB","minor":"12345"}},"fingerprint":"{hash}","ordinal":0,"role":"document","source":"EnterpriseData.xml"}}"#
            );
            assert_eq!(row.raw, expected.as_bytes());
        }
    }
    Ok(())
}

#[test]
fn reordered_control_keys_keep_identity_and_inactive_empty_member_has_no_route() -> Result<(), Error>
{
    let bytes = fixture(|manifest, files| {
        files[0].1 =
            br#"{"credit_bu_minor_str":"0","debit_bu_minor_str":"10001","account_code":"62"}
{"account_code":"80","debit_bu_minor_str":"0","credit_bu_minor_str":"10001"}
"#
            .to_vec();
        manifest["files"][0]["sha256"] =
            json!("d0613c64e854fc7b70c9a93dbcc6ad39920784d2fa33f3556e997f58598c6140");
        files[2].1.clear();
        let private = &mut manifest["files"][2];
        private["adapter_status"] = json!("NOT_APPLICABLE");
        private["row_count"] = json!(0);
        private["uncompressed_bytes"] = json!(0);
        private["sha256"] =
            json!("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    })?;
    let out = AfmigAdapter { archive: &bytes }.normalize(&PrefixedUlid::parse(ORG)?)?;
    assert!(out.pii.is_empty());
    assert_eq!(out.adapter_status[ROLE], "NOT_APPLICABLE");
    assert_eq!(
        out.batches[0].rows()[0].dedup_hash,
        "97a3709eb2a8dce12afff333a9071aa8c26d35e8765cd9812bddbe13623b679f"
    );
    Ok(())
}
