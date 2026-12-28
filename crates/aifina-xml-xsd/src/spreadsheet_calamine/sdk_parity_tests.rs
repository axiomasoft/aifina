use std::io::{Cursor, Write};

use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;
use crate::{
    AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID, AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
    AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL, AfmigUnpackPolicy, unpack_afmig_bytes,
};

fn build_xlsx_two_sheets(
    sheet1_xml: &[u8],
    sheet2_xml: &[u8],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default();
        w.start_file("[Content_Types].xml", opts)?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        )?;
        w.start_file("_rels/.rels", opts)?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        )?;
        w.start_file("xl/workbook.xml", opts)?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<x:workbook xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <x:sheets>
    <x:sheet name="Sheet1" sheetId="1" r:id="rId1"/>
    <x:sheet name="Sheet2" sheetId="2" r:id="rId2"/>
  </x:sheets>
</x:workbook>"#,
        )?;
        w.start_file("xl/_rels/workbook.xml.rels", opts)?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#,
        )?;
        w.start_file("xl/worksheets/sheet1.xml", opts)?;
        w.write_all(sheet1_xml)?;
        w.start_file("xl/worksheets/sheet2.xml", opts)?;
        w.write_all(sheet2_xml)?;
        w.finish()?;
    }
    Ok(cursor.into_inner())
}

fn build_ods_from_content_xml(content_xml: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut cursor);
        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let opts = SimpleFileOptions::default();
        w.start_file("mimetype", stored)?;
        w.write_all(b"application/vnd.oasis.opendocument.spreadsheet")?;
        w.start_file("META-INF/manifest.xml", opts)?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">
  <manifest:file-entry manifest:full-path="/" manifest:version="1.2" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
</manifest:manifest>"#,
        )?;
        w.start_file("content.xml", opts)?;
        w.write_all(content_xml)?;
        w.finish()?;
    }
    Ok(cursor.into_inner())
}

fn build_invalid_afmig_zip() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default();
        w.start_file("data.jsonl", opts)?;
        w.write_all(b"{\"ok\":true}\n")?;
        w.finish()?;
    }
    Ok(cursor.into_inner())
}

fn sample_h8_xlsx() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let s1 = br#"<?xml version="1.0" encoding="UTF-8"?>
<x:worksheet xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <x:sheetData>
    <x:row r="1">
      <x:c r="A1" t="inlineStr"><x:is><x:t>Header</x:t></x:is></x:c>
    </x:row>
    <x:row r="2">
      <x:c r="A2" t="inlineStr"><x:is><x:t>Row2</x:t></x:is></x:c>
      <x:c r="B2"/>
      <x:c r="C2" t="n"><x:v>0</x:v></x:c>
      <x:c r="D2" t="d"><x:v>2026-12-25</x:v></x:c>
      <x:c r="E2" t="inlineStr"><x:is><x:t>9007199254740993</x:t></x:is></x:c>
      <x:c r="F2" t="inlineStr"><x:is><x:t>dup-first</x:t></x:is></x:c>
      <x:c r="F2" t="inlineStr"><x:is><x:t>dup-second</x:t></x:is></x:c>
    </x:row>
  </x:sheetData>
</x:worksheet>"#;
    let s2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<x:worksheet xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <x:sheetData>
    <x:row r="1">
      <x:c r="A1" t="n"><x:v>100.05</x:v></x:c>
    </x:row>
  </x:sheetData>
</x:worksheet>"#;
    build_xlsx_two_sheets(s1, s2)
}

fn sample_h8_ods() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  office:version="1.2">
  <office:body>
    <office:spreadsheet>
      <table:table table:name="Sheet1">
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Header</text:p></table:table-cell>
        </table:table-row>
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Row2</text:p></table:table-cell>
          <table:table-cell/>
          <table:table-cell office:value-type="float" office:value="0"><text:p>0</text:p></table:table-cell>
          <table:table-cell office:value-type="date" office:date-value="2026-12-25"><text:p>2026-12-25</text:p></table:table-cell>
          <table:table-cell office:value-type="string"><text:p>9007199254740993</text:p></table:table-cell>
          <table:table-cell table:number-columns-repeated="2" office:value-type="string"><text:p>rep</text:p></table:table-cell>
        </table:table-row>
      </table:table>
      <table:table table:name="Sheet2">
        <table:table-row>
          <table:table-cell office:value-type="float" office:value="100.05"><text:p>100.05</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"#;
    build_ods_from_content_xml(xml)
}

#[test]
fn h8_xlsx_and_ods_match_legacy_coordinates_types_and_ndjson()
-> Result<(), Box<dyn std::error::Error>> {
    let opts = CalamineParseOptions::default();
    let policy = ZipGuardPolicy::spreadsheet_strict();

    let xlsx = sample_h8_xlsx()?;
    let sdk_xlsx = sdk_adapter::parse_calamine_bounded_sdk(&xlsx, &opts, policy)?;
    let leg_xlsx = parse_calamine_bounded_legacy(&xlsx, &opts, policy)?;
    assert_eq!(sdk_xlsx, leg_xlsx);
    let sdk_xlsx_ndjson = sdk_adapter::parse_calamine_to_ndjson_sdk(&xlsx, &opts)?;
    let leg_xlsx_ndjson = parse_calamine_to_ndjson_legacy(&xlsx, &opts)?;
    assert_eq!(sdk_xlsx_ndjson, leg_xlsx_ndjson);

    let r2 = &sdk_xlsx.sheets[0].rows[1];
    assert_eq!(r2.row_index, 1);
    assert!(r2.cells.iter().all(|c| c.col != 1), "B2 must stay empty");
    assert_eq!(
        r2.cells.iter().find(|c| c.col == 2).map(|c| &c.value),
        Some(&CellValue::Decimal {
            decimal_str: "0".to_owned(),
            minor_units_i64: Some(0),
        })
    );
    assert_eq!(
        r2.cells.iter().find(|c| c.col == 3).map(|c| &c.value),
        Some(&CellValue::Text {
            value: "2026-12-25".to_owned(),
        })
    );
    assert_eq!(
        r2.cells.iter().find(|c| c.col == 4).map(|c| &c.value),
        Some(&CellValue::Text {
            value: "9007199254740993".to_owned(),
        })
    );
    assert_eq!(
        r2.cells.iter().find(|c| c.col == 5).map(|c| &c.value),
        Some(&CellValue::Text {
            value: "dup-second".to_owned(),
        })
    );

    let ods = sample_h8_ods()?;
    let sdk_ods = sdk_adapter::parse_calamine_bounded_sdk(&ods, &opts, policy)?;
    let leg_ods = parse_calamine_bounded_legacy(&ods, &opts, policy)?;
    assert_eq!(sdk_ods, leg_ods);
    let sdk_ods_ndjson = sdk_adapter::parse_calamine_to_ndjson_sdk(&ods, &opts)?;
    let leg_ods_ndjson = parse_calamine_to_ndjson_legacy(&ods, &opts)?;
    assert_eq!(sdk_ods_ndjson, leg_ods_ndjson);

    let ods_r2 = &sdk_ods.sheets[0].rows[1];
    assert_eq!(ods_r2.row_index, 1);
    assert!(
        ods_r2.cells.iter().all(|c| c.col != 1),
        "ODS B2 must stay empty"
    );
    assert_eq!(
        ods_r2.cells.iter().find(|c| c.col == 2).map(|c| &c.value),
        Some(&CellValue::Decimal {
            decimal_str: "0".to_owned(),
            minor_units_i64: Some(0),
        })
    );
    assert_eq!(
        ods_r2.cells.iter().find(|c| c.col == 3).map(|c| &c.value),
        Some(&CellValue::Text {
            value: "2026-12-25".to_owned(),
        })
    );
    assert_eq!(
        ods_r2.cells.iter().find(|c| c.col == 4).map(|c| &c.value),
        Some(&CellValue::Text {
            value: "9007199254740993".to_owned(),
        })
    );
    assert_eq!(
        ods_r2.cells.iter().find(|c| c.col == 5).map(|c| &c.value),
        Some(&CellValue::Text {
            value: "rep".to_owned(),
        })
    );
    assert_eq!(
        ods_r2.cells.iter().find(|c| c.col == 6).map(|c| &c.value),
        Some(&CellValue::Text {
            value: "rep".to_owned(),
        })
    );
    Ok(())
}

#[test]
fn h9_row_and_cell_limits_exact_and_plus_one() -> Result<(), Box<dyn std::error::Error>> {
    let opts = CalamineParseOptions::default();
    let policy = ZipGuardPolicy::spreadsheet_strict();
    let empty_s2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#;

    // XLSX row limit: 500_000 ok, 500_001 rejected with status 30.
    let xlsx_row_ok = build_xlsx_two_sheets(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:A500000"/><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData>
</worksheet>"#,
        empty_s2,
    )?;
    assert_eq!(
        sdk_adapter::parse_calamine_bounded_sdk(&xlsx_row_ok, &opts, policy)?,
        parse_calamine_bounded_legacy(&xlsx_row_ok, &opts, policy)?
    );

    let xlsx_row_over = build_xlsx_two_sheets(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:A500001"/><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData>
</worksheet>"#,
        empty_s2,
    )?;
    let sdk_err = sdk_adapter::parse_calamine_bounded_sdk(&xlsx_row_over, &opts, policy)
        .err()
        .ok_or("expected XLSX 500001 row limit error (sdk)")?;
    let leg_err = parse_calamine_bounded_legacy(&xlsx_row_over, &opts, policy)
        .err()
        .ok_or("expected XLSX 500001 row limit error (legacy)")?;
    assert_eq!(
        sdk_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );
    assert_eq!(sdk_err.ffi_status_code(), leg_err.ffi_status_code());

    // XLSX cell limit: 2_000_000 ok, 2_000_001 rejected with status 30 (while row count < 500_000).
    let xlsx_cell_ok = build_xlsx_two_sheets(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:D500000"/><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData>
</worksheet>"#,
        empty_s2,
    )?;
    assert_eq!(
        sdk_adapter::parse_calamine_bounded_sdk(&xlsx_cell_ok, &opts, policy)?,
        parse_calamine_bounded_legacy(&xlsx_cell_ok, &opts, policy)?
    );

    let xlsx_cell_over = build_xlsx_two_sheets(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:G285714"/>
  <sheetData>
    <row r="1"><c r="A1"><v>1</v></c></row>
    <row r="285714"><c r="G285714"><v>2</v></c></row>
  </sheetData>
</worksheet>"#,
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:C1"/>
  <sheetData><row r="1"><c r="A1"><v>3</v></c><c r="C1"><v>4</v></c></row></sheetData>
</worksheet>"#,
    )?;
    let sdk_cell_err = sdk_adapter::parse_calamine_bounded_sdk(&xlsx_cell_over, &opts, policy)
        .err()
        .ok_or("expected XLSX 2000001 cell limit error (sdk)")?;
    let leg_cell_err = parse_calamine_bounded_legacy(&xlsx_cell_over, &opts, policy)
        .err()
        .ok_or("expected XLSX 2000001 cell limit error (legacy)")?;
    assert_eq!(
        sdk_cell_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );
    assert_eq!(
        sdk_cell_err.ffi_status_code(),
        leg_cell_err.ffi_status_code()
    );

    // ODS row limit: 500_000 ok, 500_001 rejected with status 30.
    let ods_row_over = build_ods_from_content_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
  <office:body><office:spreadsheet>
    <table:table table:name="S1">
      <table:table-row table:number-rows-repeated="500001"><table:table-cell/></table:table-row>
    </table:table>
  </office:spreadsheet></office:body>
</office:document-content>"#,
    )?;
    let ods_row_err = sdk_adapter::parse_calamine_bounded_sdk(&ods_row_over, &opts, policy)
        .err()
        .ok_or("expected ODS 500001 row limit error")?;
    assert_eq!(
        ods_row_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    // ODS row limit == 500_000 (empty repeated rows): must NOT fail with row ceiling error.
    let ods_row_ok = build_ods_from_content_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
  <office:body><office:spreadsheet>
    <table:table table:name="S1">
      <table:table-row table:number-rows-repeated="500000"><table:table-cell/></table:table-row>
    </table:table>
  </office:spreadsheet></office:body>
</office:document-content>"#,
    )?;
    let ods_row_eq_sdk = sdk_adapter::parse_calamine_bounded_sdk(&ods_row_ok, &opts, policy)?;
    let ods_row_eq_leg = parse_calamine_bounded_legacy(&ods_row_ok, &opts, policy)?;
    assert_eq!(ods_row_eq_sdk, ods_row_eq_leg);

    // ODS cell limit == 2_000_000 ok (not rejected by ceiling) vs 2_000_001 rejected.
    let ods_cell_ok = build_ods_from_content_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
  <office:body><office:spreadsheet>
    <table:table table:name="S1">
      <table:table-row table:number-rows-repeated="100000">
        <table:table-cell table:number-columns-repeated="20"/>
      </table:table-row>
    </table:table>
  </office:spreadsheet></office:body>
</office:document-content>"#,
    )?;
    let ods_cell_eq_sdk = sdk_adapter::parse_calamine_bounded_sdk(&ods_cell_ok, &opts, policy)?;
    let ods_cell_eq_leg = parse_calamine_bounded_legacy(&ods_cell_ok, &opts, policy)?;
    assert_eq!(ods_cell_eq_sdk, ods_cell_eq_leg);

    let ods_cell_over = build_ods_from_content_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
  <office:body><office:spreadsheet>
    <table:table table:name="S1">
      <table:table-row table:number-rows-repeated="100000">
        <table:table-cell table:number-columns-repeated="20"/>
      </table:table-row>
      <table:table-row><table:table-cell/></table:table-row>
    </table:table>
  </office:spreadsheet></office:body>
</office:document-content>"#,
    )?;
    let ods_cell_err = sdk_adapter::parse_calamine_bounded_sdk(&ods_cell_over, &opts, policy)
        .err()
        .ok_or("expected ODS 2000001 cell limit error")?;
    assert_eq!(
        ods_cell_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    Ok(())
}

#[test]
fn h9_corrupt_xml_name_differs_from_afmig_invalid_and_recovers()
-> Result<(), Box<dyn std::error::Error>> {
    let opts = CalamineParseOptions::default();
    let policy = ZipGuardPolicy::spreadsheet_strict();
    let bad_s1: &[u8] = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
<sheetData><row r=\"1\"><c\xff r=\"A1\"><v>1</v></c\xff></row></sheetData></worksheet>";
    let empty_s2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#;
    let corrupt_xlsx = build_xlsx_two_sheets(bad_s1, empty_s2)?;

    let sdk_err = sdk_adapter::parse_calamine_bounded_sdk(&corrupt_xlsx, &opts, policy)
        .err()
        .ok_or("expected malformed XML name error (sdk)")?;
    let leg_err = parse_calamine_bounded_legacy(&corrupt_xlsx, &opts, policy)
        .err()
        .ok_or("expected malformed XML name error (legacy)")?;
    assert!(matches!(sdk_err, XmlXsdError::XmlMalformedOrEncoding(_)));
    assert!(matches!(leg_err, XmlXsdError::XmlMalformedOrEncoding(_)));
    assert_eq!(
        sdk_err.ffi_status_code(),
        AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING
    );
    assert_eq!(sdk_err.ffi_status_code(), leg_err.ffi_status_code());

    let bad_afmig = build_invalid_afmig_zip()?;
    let afmig_err = unpack_afmig_bytes(&bad_afmig, &AfmigUnpackPolicy::default())
        .err()
        .ok_or("expected AfmigContainerInvalid error")?;
    assert!(matches!(afmig_err, XmlXsdError::AfmigContainerInvalid(_)));
    assert_eq!(
        afmig_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );
    assert_ne!(sdk_err.ffi_status_code(), afmig_err.ffi_status_code());

    // Recovery: choosing the valid workbook succeeds right after the failures.
    let good_xlsx = sample_h8_xlsx()?;
    let recovered = parse_calamine_bytes(&good_xlsx, &opts)?;
    assert_eq!(recovered.sheets.len(), 2);
    Ok(())
}
