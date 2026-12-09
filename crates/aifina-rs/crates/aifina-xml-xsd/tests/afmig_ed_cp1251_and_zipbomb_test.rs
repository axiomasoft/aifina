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
        assert!(matches!(
            normalize_osv_xlsx(&bytes),
            Err(XmlXsdError::ZipBombOrPathTraversal(_))
        ));
    }
    let mut oversized = vec![0; usize::try_from(aifina_xml_xsd::DEFAULT_MAX_UNPACKED_BYTES)? + 1];
    oversized[..4].copy_from_slice(b"PK\x03\x04");
    assert!(
        matches!(normalize_osv_xlsx(&oversized),Err(XmlXsdError::InvalidInput(reason)) if reason.contains("ceiling"))
    );
    Ok(())
}
