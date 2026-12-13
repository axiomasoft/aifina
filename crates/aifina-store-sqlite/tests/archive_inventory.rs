//! Byte limits on the finished transport and the pack's CP1251 wire envelope.
#![forbid(unsafe_code)]
use aifina_core::{BusinessDate, ProblemDetails};
use aifina_render::art93_scan_normalizer::MAX_VOLUME_BYTES;
use aifina_store_sqlite::engines::{
    on_docnpno_503_knd1184076::*, tax_demand_93nk_responder::response_deadlines,
    tks::demand_504_builder::DemandArticle,
};
use aifina_testkit::archive_evidence_scenario::SCHEMA;
use aifina_xml_xsd::Libxml2XsdValidator;
use std::{
    collections::BTreeSet,
    io::{Cursor, Read},
};

type Res = Result<(), Box<dyn std::error::Error>>;
fn invalid(e: ProblemDetails) {
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "aifina.validation.invalid_payload")
    );
}
fn inventory() -> Result<Inventory<'static>, Box<dyn std::error::Error>> {
    Ok(Inventory {
        file_id: "ON_DOCNPNO_7701_7701_7701234567770101001_20260306_12345678-1234-4123-8123-1234567890ab",
        date: BusinessDate::parse("2026-03-06")?,
        document_elements: r#"<СвОтпрДок/><СвПолДок/><СвНП/><Подписант/><ДокПредстНО КолФайл="1"><ИдФайлОсн>1165013_1</ИдФайлОсн><ДокСкан ПорНомДок="1.03" КодДок="0001" НаимДок="ТТН"><ИмяФайл>vol_001.pdf</ИмяФайл></ДокСкан></ДокПредстНО>"#,
    })
}
fn pdf(bytes: &[u8]) -> Attachment<'_> {
    Attachment {
        filename: "vol_001.pdf",
        original: bytes,
        detached_sig: None,
    }
}

#[test]
fn transport_boundaries_and_original_deduplication() -> Res {
    let mut validator = Libxml2XsdValidator::new();
    validator.register_schema(SCHEMA_ID, SCHEMA.as_bytes().to_vec());
    let form = inventory()?;
    let empty = BTreeSet::new();
    let mut payload = b"%PDF-1.4\n%%EOF".to_vec();
    let send =
        |data: &[u8], cap| build_container_with_limit(&form, &[pdf(data)], &empty, &validator, cap);
    let zip = send(&payload, MAX_PACKAGE_BYTES)?;
    // EOCD, two local and central headers, both names twice, XML, PDF.
    // 22 + 2*(30+46) + 2*(90+11) + 451 + 14 = 841.
    let size = 841;
    assert_eq!(zip.len(), 841);
    invalid(send(&payload, size - 1).expect_err("over cap"));
    for limit in [size, size + 1] {
        assert_eq!(send(&payload, limit)?.len(), 841);
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(zip))?;
    let mut xml = Vec::new();
    zip.by_name(&format!("{}.xml", form.file_id))?
        .read_to_end(&mut xml)?;
    let (text, _, lossy) = encoding_rs::WINDOWS_1251.decode(&xml);
    assert!(!lossy);
    assert!(text.contains(r#"ВерсФорм="5.03"><Документ КНД="1184002" ДатаДок="06.03.2026">"#));
    assert!(text.contains("ТТН"));
    invalid(build_container(&form, &[], &empty, &validator).expect_err("empty"));
    for already in [false, true] {
        let prior = if already {
            BTreeSet::from([sha2::Sha256::digest(&payload).into()])
        } else {
            BTreeSet::new()
        };
        let files = [pdf(&payload), pdf(&payload)];
        let err = build_container(
            &form,
            &files[..if already { 1 } else { 2 }],
            &prior,
            &validator,
        )
        .expect_err("duplicate");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.archive.already_submitted")
        );
    }
    for len in [MAX_VOLUME_BYTES - 1, MAX_VOLUME_BYTES, MAX_VOLUME_BYTES + 1] {
        payload.resize(len, b' ');
        let r = send(&payload, MAX_PACKAGE_BYTES);
        if len > MAX_VOLUME_BYTES {
            invalid(r.expect_err("oversize scan"));
        } else {
            let mut z = zip::ZipArchive::new(Cursor::new(r?))?;
            assert_eq!(z.by_name("vol_001.pdf")?.size(), u64::try_from(len)?);
        }
    }
    Ok(())
}
use sha2::Digest;

#[cfg(feature = "ci-shadow-uppsala")]
#[test]
fn sandbox_and_shadow_agree_on_inventory() -> Res {
    use aifina_parser_sandbox::{SandboxedParserHost, resolve_parser_worker_binary};
    use aifina_ports::XsdValidator;
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join(format!("{SCHEMA_ID}.xsd")), SCHEMA)?;
    let root = std::env::var_os("AIFINA_PRIMARY_XSD_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dir.path().to_owned());
    let schema = std::fs::read(root.join(format!("{SCHEMA_ID}.xsd")))?;
    let host = SandboxedParserHost::new(
        resolve_parser_worker_binary().ok_or("worker")?,
        Some(root.canonicalize()?),
    );
    let xml = if root == dir.path() {
        let form = inventory()?;
        let bytes = build_container(&form, &[pdf(b"%PDF-1.4")], &BTreeSet::new(), &host)?;
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes))?;
        let mut xml = Vec::new();
        zip.by_name(&format!("{}.xml", form.file_id))?
            .read_to_end(&mut xml)?;
        xml
    } else {
        std::fs::read(std::env::var("AIFINA_ARCHIVE_INVENTORY_XML")?)?
    };
    for (from, to, valid) in [
        ("5.03", "5.03", true),
        ("5.03", "5.02", false),
        ("1184002", "1184076", false),
    ] {
        let mut input = xml.to_owned();
        let i = input
            .windows(from.len())
            .position(|s| s == from.as_bytes())
            .ok_or("field")?;
        input[i..i + to.len()].copy_from_slice(to.as_bytes());
        assert_eq!(host.validate(&input, SCHEMA_ID)?.valid, valid);
        assert_eq!(
            aifina_xml_xsd::validate_shadow_uppsala(&input, &schema, SCHEMA_ID)?.valid,
            valid
        );
    }
    Ok(())
}

#[test]
fn transferred_workdays_and_deadline_precedence() -> Res {
    use DemandArticle::*;
    let d = |day| BusinessDate::new(2026, 3, day);
    let dates = [6, 7, 10, 11, 12, 13, 16, 17, 18, 19, 20]
        .into_iter()
        .map(d)
        .collect::<Result<BTreeSet<_>, _>>()?;
    for (article, answer) in [(Art93, 20), (Art93_1, 13)] {
        let due = response_deadlines(d(5)?, d(6)?, article, &dates)?;
        assert_eq!(
            (
                due.notification_due_on,
                due.demand.receipt_due_on,
                due.demand.answer_due_on
            ),
            (d(7)?, d(13)?, d(answer)?)
        );
    }
    for (received, article, days, code) in [
        (4, Art93, &dates, "aifina.tax.invalid_input"),
        (6, Art88_3, &dates, "aifina.validation.invalid_payload"),
        (6, Art93, &BTreeSet::new(), "aifina.tax.invalid_input"),
    ] {
        let e = response_deadlines(d(5)?, d(received)?, article, days).expect_err("invalid demand");
        assert_eq!((e.status, e.code.as_str()), (422, code));
    }
    Ok(())
}
