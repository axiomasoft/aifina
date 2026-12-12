//! Boundary evidence from the verified extractor and the draft-only mapper.
use aifina_core::{BusinessDate, PartyId, PrefixedUlid, canonicalize_jcs_bytes};
use aifina_migration::{
    ingest::{AfmigAdapter, MigrationSourceAdapter},
    mapper::ai_coa_mapper::{AiCoaMapper, MappingError, SubcontoType},
    normalize::party_inn_kpp_dedup::{
        DonorParty, DonorProfile, NormalizeError, deduplicate_parties,
    },
};
use aifina_testkit::extractor_archive::afmig;
use aifina_xml_xsd::XmlXsdError;
use std::io::{Cursor, Write};
type Error = Box<dyn std::error::Error>;

#[test]
fn duplicates_reuse_first_identity_and_invalid_checksums_fail() -> Result<(), Error> {
    let party = |id, inn, kpp| DonorParty {
        inn,
        kpp,
        party_id: PartyId::from_parts(1, 0, id),
    };
    let ids = deduplicate_parties(&[
        party(1, "7707083893", Some("770701001")),
        party(2, " 7707083893 ", Some("770701001")),
        party(3, "7707083893", Some("770702001")),
        party(4, "500100732259", None),
        party(5, "500100732259", None),
    ])?;
    assert_eq!(ids, [1, 1, 3, 4, 4].map(|n| PartyId::from_parts(1, 0, n)));
    for (inn, kpp) in [
        ("7707083894", Some("770701001")),
        ("500100732258", None),
        ("7707083893", None),
        ("7707083893", Some("X70701001")),
    ] {
        assert_eq!(
            deduplicate_parties(&[party(1, inn, kpp)]),
            Err(NormalizeError::Identity)
        );
    }
    Ok(())
}

#[test]
fn intercepted_prompt_only_contains_public_metadata() -> Result<(), Error> {
    let private = "Private Name 7707083893 1250050";
    let prompt = AiCoaMapper::prompt(
        1,
        "62.01",
        private,
        &[SubcontoType::Party, SubcontoType::Contract],
    )?;
    assert_eq!(
        prompt,
        r#"{"code":"62.01","subconto_types":["party","contract"]}"#
    );
    for (tier, code) in [
        (2, "62.01"),
        (1, "7707083893"),
        (1, "62.Private Name"),
        (1, "1250050"),
    ] {
        assert!(matches!(
            AiCoaMapper::prompt(tier, code, "", &[]),
            Err(MappingError)
        ));
    }
    Ok(())
}

#[test]
fn changed_control_version_digest_is_rejected_before_staging() -> Result<(), Error> {
    let org = PrefixedUlid::parse("org_01J00000000000000000000000")?;
    let profile = DonorProfile::preflight(
        br#"{"transition_date":"2026-01-01","donor_topology":"ACCOUNTING_SINGLE","safe_mode":true}"#,
        BusinessDate::parse("2026-01-01")?,
    )?;
    let source = afmig("EXTRACTED", false, false)?;
    let clean = profile.normalize(&AfmigAdapter { archive: &source }, &org, &[])?;
    assert_eq!(clean.osv.len(), 2);
    assert_eq!(clean.osv[0].closing_debit_minor, 10001);
    assert_eq!(clean.pii[0].rows, 1);
    for row in clean.batches.iter().flat_map(|b| b.rows()) {
        let raw = std::str::from_utf8(&row.raw)?;
        for term in ["Private Name", "passport", "0000 000000"] {
            assert!(!raw.contains(term));
        }
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(source))?;
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..zip.len() {
        let file = zip.by_index(index)?;
        if file.name()? == "manifest.json" {
            let mut manifest: serde_json::Value = serde_json::from_reader(file)?;
            manifest["files"][0]["sha256"] =
                "04c6c0ded79c41654c643657fd515c1f853effad0af78956a0e238218e1cdf88".into();
            out.start_file("manifest.json", zip::write::SimpleFileOptions::default())?;
            out.write_all(&canonicalize_jcs_bytes(&manifest)?)?;
        } else {
            out.raw_copy_file(file)?;
        }
    }
    let bytes = out.finish()?.into_inner();
    let err = AfmigAdapter { archive: &bytes }
        .normalize(&org)
        .unwrap_err();
    assert_eq!(err.ffi_status_code(), 61);
    let XmlXsdError::AfmigContainerInvalid(message) = err else {
        return Err("wrong archive diagnostic".into());
    };
    assert_eq!(
        message,
        concat!(
            "SHA-256 mismatch for 'control_osv.jsonl': expected ",
            "04c6c0ded79c41654c643657fd515c1f853effad0af78956a0e238218e1cdf88, got ",
            "14c6c0ded79c41654c643657fd515c1f853effad0af78956a0e238218e1cdf88"
        )
    );
    Ok(())
}
