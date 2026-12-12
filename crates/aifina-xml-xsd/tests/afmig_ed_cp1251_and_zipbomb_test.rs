//! Byte-level smoke checks for the migration source parsers.
use std::io::{Cursor, Write};

use aifina_core::CurrencyCode;
use aifina_xml_xsd::{
    XmlXsdError, enterprise_data_stream::stream_enterprise_data,
    onec_osv_xlsx_normalizer::normalize_osv_xlsx,
};
use encoding_rs::WINDOWS_1251;
use rust_xlsxwriter::{Format, Formula, Workbook};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn false_utf8_prolog_recovers_cyrillic_and_exact_kopecks() -> TestResult {
    let source = r#"<?xml version="1.0" encoding="UTF-8"?><Message FormatVersion="1.20"><Body><Документ.Оплата><Ссылка>реф</Ссылка><Наименование>Счёт &amp; Ёлка</Наименование><СуммаДокумента>9123456789012.34</СуммаДокумента></Документ.Оплата></Body></Message>"#.replace("Ёлка","Ёл\x1fка");
    let source = source.replace("<Body>", &format!("{}<Body>", " ".repeat(6000)));
    let (bytes, _, errors) = WINDOWS_1251.encode(&source);
    assert!(!errors);
    let mut objects = Vec::new();
    let summary = stream_enterprise_data(bytes.as_ref(), CurrencyCode::RUB, |row| {
        objects.push(row);
        Ok(())
    })?;
    assert_eq!(
        (
            summary.format_version.as_str(),
            summary.sanitized_control_bytes
        ),
        ("1.20", 1)
    );
    assert_eq!(summary.detected_encoding, "windows-1251");
    assert_eq!(summary.object_count, 1);
    let [row] = objects.as_slice() else {
        return Err("expected one document".into());
    };
    assert_eq!(row.object_type, "Оплата");
    assert_eq!(row.reference, "реф");
    assert_eq!(row.description.as_deref(), Some("Счёт & Ёлка"));
    assert_eq!(
        row.amount.ok_or("missing amount")?.minor,
        912_345_678_901_234
    );
    Ok(())
}

#[test]
fn merged_osv_headers_map_each_side_and_period_exactly() -> TestResult {
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    let fmt = Format::new();
    sheet.write_string(0, 0, "Оборотно-сальдовая ведомость за период")?;
    sheet.merge_range(1, 0, 2, 0, "Счёт", &fmt)?;
    for (col, title) in [
        (1, "Сальдо на начало периода"),
        (3, "Обороты за период"),
        (5, "Сальдо на конец периода"),
    ] {
        sheet.merge_range(1, col, 1, col + 1, title, &fmt)?;
        sheet
            .write_string(2, col, "Кредит")?
            .write_string(2, col + 1, "Дебет")?;
    }
    for (col, value) in ["62", "0", "12,34", "0,01", "10", "0", "22,33"]
        .into_iter()
        .enumerate()
    {
        sheet.write_string(3, u16::try_from(col)?, value)?;
    }
    sheet.write_formula(3, 6, Formula::new("12.34+10-0.01").set_result("22.33"))?;
    let rows = normalize_osv_xlsx(&book.save_to_buffer()?)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].account, "62");
    assert_eq!(rows[0].balances, [[1234, 0], [1000, 1], [2233, 0]]);
    Ok(())
}

#[test]
fn workbook_rejects_traversal_compression_bomb_and_oversize_input() -> TestResult {
    for (name, payload) in [
        ("../workbook.xml", b"xml".as_slice()),
        ("xl/workbook.xml", &[0; 65536]),
    ] {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer.start_file(
            name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )?;
        writer.write_all(payload)?;
        let bytes = writer.finish()?.into_inner();
        let err = normalize_osv_xlsx(&bytes)
            .err()
            .ok_or("unexpected acceptance")?;
        assert_eq!(err.ffi_status_code(), 30);
        assert!(
            err.to_string().contains(if name.starts_with("..") {
                "path traversal '..'"
            } else {
                "compression ratio 50:1"
            }),
            "{err}"
        );
    }
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer.add_symlink("xl/workbook.xml", "other", SimpleFileOptions::default())?;
    let err = normalize_osv_xlsx(&writer.finish()?.into_inner())
        .err()
        .ok_or("unexpected acceptance")?;
    assert_eq!(err.ffi_status_code(), 30);
    assert!(
        matches!(err,XmlXsdError::ZipBombOrPathTraversal(s) if s=="symbolic link forbidden in archive entry 'xl/workbook.xml'")
    );
    let mut oversized = vec![0; 134_217_729];
    oversized[..4].copy_from_slice(b"PK\x03\x04");
    let err = normalize_osv_xlsx(&oversized)
        .err()
        .ok_or("unexpected acceptance")?;
    assert_eq!(err.ffi_status_code(), 3);
    assert!(matches!(err,XmlXsdError::InvalidInput(s) if s=="XLSX exceeds input byte ceiling"));
    Ok(())
}

#[test]
fn workbook_inflated_limit_is_independent_of_ratio() -> TestResult {
    // Reuse a compressed 1 MiB block with enough entropy to stay below 50:1.
    let mut block = vec![0; 1 << 20];
    blake3::Hasher::new()
        .finalize_xof()
        .fill(&mut block[..32768]);
    let mut source = ZipWriter::new(Cursor::new(Vec::new()));
    source.start_file(
        "block",
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
    )?;
    source.write_all(&block)?;
    let mut source = zip::ZipArchive::new(source.finish()?)?;
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..128 {
        writer.raw_copy_file_rename(source.by_index(0)?, format!("xl/part{index}.xml"))?;
    }
    writer.start_file("xl/workbook.xml", SimpleFileOptions::default())?;
    writer.write_all(b"x")?;
    let bytes = writer.finish()?.into_inner();
    assert!(bytes.len() < 5 << 20);
    let err = normalize_osv_xlsx(&bytes)
        .err()
        .ok_or("unexpected acceptance")?;
    assert_eq!(err.ffi_status_code(), 30);
    assert!(
        matches!(&err,XmlXsdError::ZipBombOrPathTraversal(s) if s=="archive exceeded total unpacked limit of 134217728 bytes at entry 'xl/workbook.xml' (observed 134217729 bytes)"),
        "{err}"
    );
    Ok(())
}

fn document(
    version: &str,
    fields: &str,
) -> Result<Vec<aifina_xml_xsd::enterprise_data_stream::EnterpriseRecord>, XmlXsdError> {
    let xml = format!(
        "<Message FormatVersion='{version}'><Body><Document.Sale><Ref>A</Ref>{fields}</Document.Sale></Body></Message>"
    );
    let mut rows = Vec::new();
    let summary = stream_enterprise_data(xml.as_bytes(), CurrencyCode::RUB, |row| {
        rows.push(row);
        Ok(())
    })?;
    assert_eq!(summary.format_version, version);
    assert_eq!(summary.object_count, 1);
    Ok(rows)
}

#[test]
fn enterprise_versions_and_duplicate_fields() -> TestResult {
    for version in [
        "1.5", "1.6", "1.7", "1.8", "1.9", "1.10", "1.11", "1.12", "1.13", "1.14", "1.15", "1.16",
        "1.17", "1.18", "1.19", "1.20",
    ] {
        let rows = document(
            version,
            "<GUID>A</GUID><Amount>1.23</Amount><Amount>1.23</Amount>",
        )?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].reference, "A");
        assert_eq!(rows[0].object_type, "Sale");
        assert_eq!(rows[0].amount.ok_or("missing total")?.minor, 123);
    }
    for version in ["1.4", "1.21", "1.x"] {
        let err = document(version, "").err().ok_or("unexpected acceptance")?;
        assert_eq!(err.ffi_status_code(), 61);
        assert!(
            matches!(err, XmlXsdError::AfmigContainerInvalid(s) if s==format!("unsupported EnterpriseData version '{version}' (supported: 1.5..=1.20)"))
        );
    }
    for fields in [
        "<GUID>B</GUID>",
        "<Amount>1</Amount><Amount>2</Amount>",
        "<Currency>USD</Currency><Currency>EUR</Currency>",
        "<Description>A</Description><Description>B</Description>",
    ] {
        let err = document("1.10", fields)
            .err()
            .ok_or("unexpected acceptance")?;
        assert_eq!(err.ffi_status_code(), 61);
        assert!(
            matches!(err,XmlXsdError::AfmigContainerInvalid(s) if s=="conflicting EnterpriseData fields")
        );
    }
    assert_eq!(
        document("1.5", "<Amount>123</Wrong>")
            .err()
            .ok_or("unexpected acceptance")?
            .ffi_status_code(),
        31
    );
    Ok(())
}

#[test]
fn document_scale_precedes_conversion_and_money_ceiling() -> TestResult {
    for currency in ["RUB", "USD", "EUR", "KZT", "AED", "CNY"] {
        for (total, expected) in [
            ("0", 0),
            ("+0.01", 1),
            ("-12,30", -1230),
            ("9999999999999.99", 999_999_999_999_999),
            ("-9999999999999.99", -999_999_999_999_999),
        ] {
            let fields = format!("<Currency>{currency}</Currency><Amount>{total}</Amount>");
            let value = document("1.10", &fields)?[0]
                .amount
                .ok_or("missing total")?;
            assert_eq!((value.currency.as_str(), value.minor), (currency, expected));
        }
    }
    for currency in ["JPY", "KWD"] {
        for total in ["0", "12", "1.234", "bad", "92233720368547758.08"] {
            let fields = format!("<Currency>{currency}</Currency><Amount>{total}</Amount>");
            let err = document("1.10", &fields)
                .err()
                .ok_or("unexpected acceptance")?;
            assert_eq!(err.ffi_status_code(), 61);
            assert!(
                matches!(err,XmlXsdError::AfmigContainerInvalid(s) if s=="unsupported currency minor-unit scale")
            );
        }
    }
    for (total, code) in [
        ("1.001", 31),
        ("-0.001", 31),
        ("bad", 31),
        ("92233720368547758.08", 31),
        ("-92233720368547758.09", 31),
        ("10000000000000", 61),
        ("-10000000000000", 61),
    ] {
        let err = document("1.10", &format!("<Amount>{total}</Amount>"))
            .err()
            .ok_or("unexpected acceptance")?;
        assert_eq!(err.ffi_status_code(), code);
        if code == 61 {
            assert!(
                matches!(err,XmlXsdError::AfmigContainerInvalid(s) if s=="document total out of range")
            );
        }
    }
    Ok(())
}

fn trial_balance(lines: &[(&str, [&str; 6])]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    let fmt = Format::new();
    sheet.merge_range(0, 0, 1, 0, "Account", &fmt)?;
    for (col, name) in [(2, "Opening"), (5, "Turnover"), (8, "Closing")] {
        sheet.merge_range(0, col, 0, col + 1, name, &fmt)?;
        sheet
            .write_string(1, col, "Debit")?
            .write_string(1, col + 1, "Credit")?;
    }
    for (i, (name, values)) in lines.iter().enumerate() {
        let row = u32::try_from(i)? + 2;
        sheet.write_string(row, 0, *name)?;
        for (col, value) in [2, 3, 5, 6, 8, 9].into_iter().zip(values) {
            if !value.is_empty() {
                sheet.write_string(row, col, *value)?;
            }
        }
    }
    Ok(book.save_to_buffer()?)
}

#[test]
fn subconto_leaves_reconcile_to_account_controls() -> TestResult {
    let debit = ["10", "", "5", "1", "14", ""];
    let credit = ["", "10", "1", "5", "", "14"];
    let bytes = trial_balance(&[
        ("62", debit),
        ("  Customer A", debit),
        ("    Contract", debit),
        ("      Doc1", ["6", "", "2", "1", "7", ""]),
        ("      Doc2", ["4", "", "3", "", "7", ""]),
        ("80", credit),
        ("Total", ["10", "10", "6", "6", "14", "14"]),
    ])?;
    let rows = normalize_osv_xlsx(&bytes)?;
    assert_eq!(
        rows.iter()
            .map(|r| (r.account.as_str(), r.balances))
            .collect::<Vec<_>>(),
        [
            ("62", [[1000, 0], [500, 100], [1400, 0]]),
            ("80", [[0, 1000], [100, 500], [0, 1400]])
        ]
    );
    for (labels, reason) in [
        (
            &["62", " A", "  B", "   C", "    D"][..],
            "invalid OSV subconto indentation",
        ),
        (&["62", " A", "   C"], "invalid OSV subconto indentation"),
        (&[" A"], "invalid OSV subconto indentation"),
        (&["62", " A", " B"], "OSV subtotal mismatch"),
    ] {
        let lines = labels.iter().map(|name| (*name, debit)).collect::<Vec<_>>();
        let err = normalize_osv_xlsx(&trial_balance(&lines)?)
            .err()
            .ok_or("unexpected acceptance")?;
        assert_eq!(err.ffi_status_code(), 3);
        assert!(matches!(err,XmlXsdError::InvalidInput(s) if s==reason));
    }
    Ok(())
}

#[test]
#[cfg(target_os = "linux")]
fn streaming_unpack_peak_rss() -> TestResult {
    use aifina_xml_xsd::{AfmigUnpackPolicy, unpack_afmig_file_to_staging_dir};
    use std::{fs, path::PathBuf, process::Command};
    const INPUT: &str = "AIFINA_RSS_FIXTURE_DIR";
    const DIGEST: &str = "f409561e1f3ebf3d2336faabb35c9677335d7de1b1459953cc8202e3afe898eb";
    if let Some(dir) = std::env::var_os(INPUT) {
        let dir = PathBuf::from(dir);
        let stage = dir.join("stage");
        let rss = |field: &str| -> Result<u64, Box<dyn std::error::Error>> {
            let status = fs::read_to_string("/proc/self/status")?;
            Ok(status
                .lines()
                .find(|line| line.starts_with(field))
                .and_then(|line| line.split_whitespace().nth(1))
                .ok_or("missing RSS")?
                .parse()?)
        };
        let before = rss("VmRSS:")?;
        let report = unpack_afmig_file_to_staging_dir(
            &dir.join("large.afmig"),
            &stage,
            &AfmigUnpackPolicy::default(),
        )?;
        let peak = rss("VmHWM:")?;
        let delta = peak.checked_sub(before).ok_or("invalid RSS")?;
        eprintln!("streaming RSS baseline={before} peak={peak} increment={delta} KiB");
        assert!(delta <= 16384);
        assert_eq!(report.chunks.len(), 1);
        let chunk = &report.chunks[0];
        assert_eq!(
            (chunk.record_count, chunk.bytes, chunk.sha256.as_str()),
            (1024, 67108864, DIGEST)
        );
        assert_eq!(fs::metadata(stage.join("items.jsonl"))?.len(), 67108864);
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let mut writer = ZipWriter::new(fs::File::create(dir.path().join("large.afmig"))?);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("items.jsonl", options)?;
    let line = format!("{{\"v\":\"{}\"}}\n", "a".repeat(65527));
    for _ in 0..1024 {
        writer.write_all(line.as_bytes())?;
    }
    writer.start_file("manifest.json", options)?;
    writer.write_all(&aifina_core::canonicalize_jcs_bytes(&serde_json::json!({
        "package_format":"afmig/1","schema_version":"1.0.0",
        "files":[{"archive_path":"items.jsonl","sha256":DIGEST,"row_count":1024,"uncompressed_bytes":67108864}]
    }))?)?;
    drop(writer.finish()?);
    let result = Command::new(std::env::current_exe()?)
        .args(["--exact", "streaming_unpack_peak_rss", "--nocapture"])
        .env(INPUT, dir.path())
        .output()?;
    let log = String::from_utf8(result.stderr)?;
    eprint!("{log}");
    assert!(result.status.success() && log.contains("streaming RSS baseline="));
    Ok(())
}

#[test]
fn workbook_amounts_preserve_signed_minor_limits() -> TestResult {
    let bytes = trial_balance(&[(
        "62",
        [
            "0",
            "-0,01",
            "+1.20",
            "1 000,00",
            "92233720368547758.07",
            "-92233720368547758.08",
        ],
    )])?;
    assert_eq!(
        normalize_osv_xlsx(&bytes)?[0].balances,
        [[0, -1], [120, 100000], [i64::MAX, i64::MIN]]
    );
    for bad in ["0.001", "92233720368547758.08", "-92233720368547758.09"] {
        let bytes = trial_balance(&[("62", [bad, "", "", "", "", ""])])?;
        assert_eq!(
            normalize_osv_xlsx(&bytes)
                .err()
                .ok_or("unexpected acceptance")?
                .ffi_status_code(),
            31
        );
    }
    Ok(())
}
