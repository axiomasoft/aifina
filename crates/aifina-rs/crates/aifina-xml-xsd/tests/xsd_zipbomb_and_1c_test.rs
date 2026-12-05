//! End-to-end integration tests for `aifina-xml-xsd` (P1.3 §4.1):
//! - Anti-Zip-bomb guard (150 MiB bomb with forged 1 KiB header, `../../evil.xml`, symlink)
//! - XXE / `<!DOCTYPE` / `<!ENTITY` / external `schemaLocation` & `xs:import` rejection
//! - Offline XSD validation of `windows-1251` УПД 5.03 (with line 5б) and НДС 5.12 + GNIVC errors
//! - `1CClientBankExchange 1.03` autodetect across `windows-1251`, `CP866`, and `UTF-8`
//! - `.afmig` streaming unpacker (SHA-256/BLAKE3 + `EnterpriseData 1.16`) & `calamine` `.xlsx`

use std::io::{Cursor, Write};

use encoding_rs::{IBM866, WINDOWS_1251};
use sha2::{Digest, Sha256};
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

use aifina_xml_xsd::{
    AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID, AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
    AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION, AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL,
    AfmigUnpackPolicy, CalamineParseOptions, CellValue, DetectedEncoding, XmlXsdError,
    XsdCatalogPack, XsdValidationOptions, ZipGuardPolicy, decode_client_bank_1c, decode_fns_xml,
    decode_xml_1c_lenient, inspect_enterprise_data_xml, inspect_zip_archive, parse_calamine_bytes,
    parse_client_bank_1c, unpack_afmig_bytes, validate_xml_xsd, validate_xml_xsd_with_report,
    xsd_offline_validator::compile_raw_xsd_bytes,
};

/// Builds a synthetic ZIP archive containing `total_unpacked_bytes` of zeros and then patches
/// both the Local File Header and Central Directory `uncompressed_size` fields to `forged_size`
/// so we verify the guard ignores forged ZIP metadata and counts actual decompressed stream bytes.
fn build_forged_zip_bomb(total_unpacked_bytes: usize, forged_size: u32) -> Result<Vec<u8>, String> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer
            .start_file("bomb.xml", opts)
            .map_err(|e| e.to_string())?;
        let chunk = [0u8; 64 * 1024];
        let mut remaining = total_unpacked_bytes;
        while remaining > 0 {
            let n = remaining.min(chunk.len());
            writer.write_all(&chunk[..n]).map_err(|e| e.to_string())?;
            remaining -= n;
        }
        writer.finish().map_err(|e| e.to_string())?;
    }

    let mut bytes = cursor.into_inner();
    // Patch Local File Header uncompressed_size (offset 22..26 in LFH starting with PK\x03\x04).
    if bytes.len() >= 26 && &bytes[0..4] == b"PK\x03\x04" {
        bytes[22..26].copy_from_slice(&forged_size.to_le_bytes());
    }
    // Patch Central Directory uncompressed_size (offset 24..28 in CDH starting with PK\x01\x02).
    if let Some(cd_pos) = bytes.windows(4).position(|w| w == b"PK\x01\x02")
        && cd_pos + 28 <= bytes.len()
    {
        bytes[cd_pos + 24..cd_pos + 28].copy_from_slice(&forged_size.to_le_bytes());
    }
    Ok(bytes)
}

#[test]
fn zip_bomb_150mib_with_forged_1kib_header_aborts_with_status_30() -> Result<(), String> {
    let bomb = build_forged_zip_bomb(150 * 1024 * 1024, 1024)?;
    let policy = ZipGuardPolicy::default();
    let res = inspect_zip_archive(&bomb, &policy);
    match res {
        Err(err @ XmlXsdError::ZipBombOrPathTraversal(_)) => {
            assert_eq!(
                err.ffi_status_code(),
                AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
            );
            Ok(())
        }
        other => Err(format!("expected ZipBombOrPathTraversal, got {other:?}")),
    }
}

#[test]
fn zip_bomb_byte_ceiling_enforced_even_with_high_ratio_allowance_and_forged_header()
-> Result<(), String> {
    // 512 KiB of zeros with forged header 1 KiB, policy allows 10_000:1 ratio but caps unpacked at 256 KiB.
    let bomb = build_forged_zip_bomb(512 * 1024, 1024)?;
    let policy = ZipGuardPolicy {
        max_unpacked_bytes: 256 * 1024,
        max_single_entry_bytes: 256 * 1024,
        max_compression_ratio: 10_000,
        max_entries: 16,
        forbid_macros: false,
    };
    let res = inspect_zip_archive(&bomb, &policy);
    match res {
        Err(ref err @ XmlXsdError::ZipBombOrPathTraversal(ref msg)) => {
            assert_eq!(
                err.ffi_status_code(),
                AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
            );
            assert!(
                msg.contains("limit"),
                "expected byte limit diagnostic, got: {msg}"
            );
            Ok(())
        }
        other => Err(format!("expected ZipBombOrPathTraversal, got {other:?}")),
    }
}

#[test]
fn zip_path_traversal_and_symlink_rejected_with_status_30() -> Result<(), String> {
    // 1. Path traversal `../../evil.xml`
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        writer
            .start_file("../../evil.xml", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        writer.write_all(b"<evil/>").map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    let err = inspect_zip_archive(cursor.get_ref(), &ZipGuardPolicy::default())
        .err()
        .ok_or_else(|| "expected path traversal rejection".to_owned())?;
    assert_eq!(
        err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    // 2. Symlink entry (`add_symlink` sets POSIX S_IFLNK 0o120000 in external attributes)
    let mut sym_cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut sym_cursor);
        writer
            .add_symlink(
                "link_to_etc_passwd",
                "/etc/passwd",
                SimpleFileOptions::default(),
            )
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    let sym_err = inspect_zip_archive(sym_cursor.get_ref(), &ZipGuardPolicy::default())
        .err()
        .ok_or_else(|| "expected symlink rejection".to_owned())?;
    assert_eq!(
        sym_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );
    Ok(())
}

#[test]
fn xxe_doctype_entity_and_external_schema_location_rejected_with_status_31() -> Result<(), String> {
    let catalog = XsdCatalogPack::builtin_fns_sfr_baseline();
    let opts = XsdValidationOptions::default();

    let xxe_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<Файл ИдФайл="ON_NSCHFDOPPR_TEST" ВерсФорм="5.03">&xxe;</Файл>"#
        .as_bytes();
    let err = validate_xml_xsd(xxe_xml, &catalog, &opts)
        .err()
        .ok_or_else(|| "expected XXE DOCTYPE rejection".to_owned())?;
    assert_eq!(
        err.ffi_status_code(),
        AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING
    );

    let ext_loc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Файл xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
      xsi:schemaLocation="http://evil.example/schema.xsd"
      ИдФайл="ON_NSCHFDOPPR_TEST" ВерсФорм="5.03"/>"#
        .as_bytes();
    let ext_err = validate_xml_xsd(ext_loc_xml, &catalog, &opts)
        .err()
        .ok_or_else(|| "expected external schemaLocation rejection".to_owned())?;
    assert_eq!(
        ext_err.ffi_status_code(),
        AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING
    );

    let ext_xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:import namespace="urn:evil" schemaLocation="https://evil.example/import.xsd"/>
</xs:schema>"#;
    let xsd_err = compile_raw_xsd_bytes(ext_xsd)
        .err()
        .ok_or_else(|| "expected external xs:import rejection".to_owned())?;
    assert_eq!(
        xsd_err.ffi_status_code(),
        AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING
    );
    Ok(())
}

#[test]
fn valid_upd_503_and_nds_512_win1251_pass_and_gnivc_violations_return_status_32()
-> Result<(), String> {
    let catalog = XsdCatalogPack::builtin_fns_sfr_baseline();
    let opts = XsdValidationOptions::default();

    // 1. Valid УПД 5.03 in windows-1251 (with line 5б `НомСчФПродАв`/`ДатаСчФПродАв`)
    let upd_utf8 = r#"<?xml version="1.0" encoding="windows-1251"?>
<Файл ИдФайл="ON_NSCHFDOPPR_2BM-123_2BM-456_20260401_GUID" ВерсФорм="5.03">
  <Документ КНД="1115131" Функция="СЧФДОП" ДатаИнфПр="01.04.2026">
    <СвСчФакт НомерДок="42" ДатаДок="01.04.2026" КодОКВ="643">
      <СвПрод><ИдСв><СвЮЛУч ИННЮЛ="7707083893" КПП="773601001"/></ИдСв></СвПрод>
      <СвПокуп><ИдСв><СвЮЛУч ИННЮЛ="7702070139" КПП="770201001"/></ИдСв></СвПокуп>
      <СвАвСчФ НомСчФПродАв="АВ-100" ДатаСчФПродАв="15.03.2026"/>
    </СвСчФакт>
    <ТаблСчФакт>
      <СведТов НомСтр="1" НаимТов="Серверная стойка" КолТов="2.500" ЦенаТов="10000.00" СтТовБезНДС="25000.00" СтТовУчНал="30500.00"/>
      <ВсегоОпл СтТовБезНДСВсего="25000.00" СтТовУчНалВсего="30500.00"/>
    </ТаблСчФакт>
  </Документ>
</Файл>"#;
    let (upd_win1251, _, unmapped) = WINDOWS_1251.encode(upd_utf8);
    assert!(!unmapped);

    // Raw bytes preserved verbatim for GOST verification.
    let decoded = decode_fns_xml(&upd_win1251).map_err(|e| e.to_string())?;
    assert_eq!(decoded.encoding, DetectedEncoding::Windows1251);
    assert_eq!(decoded.raw_bytes, upd_win1251.as_ref());

    let upd_report = validate_xml_xsd(&upd_win1251, &catalog, &opts).map_err(|e| e.to_string())?;
    assert!(upd_report.valid);
    assert_eq!(upd_report.schema_id, "ON_NSCHFDOPPR");
    assert_eq!(upd_report.format_version, "5.03");
    assert_eq!(upd_report.detected_encoding, "windows-1251");
    assert_eq!(
        upd_report.raw_sha256,
        hex::encode(Sha256::digest(&upd_win1251))
    );
    assert!(
        upd_report
            .extracted_cells
            .iter()
            .any(|c| c.target == "НомСчФПродАв" && c.value == "АВ-100")
    );

    // 2. Valid НДС 5.12 in windows-1251
    let nds_utf8 = r#"<?xml version="1.0" encoding="windows-1251"?>
<Файл ИдФайл="NO_NDS_7707_7707_7707083893773601001_20260425_GUID" ВерсФорм="5.12">
  <Документ КНД="1151001" ДатаДок="25.04.2026" Период="21" ОтчетГод="2026">
    <СвНП><НПЮЛ ИННЮЛ="7707083893" КПП="773601001"/></СвНП>
    <НДС>
      <СумУпл1П ОКТМО="45382000" КБК="18210301000011000110" СумНалПУпл="5500"/>
      <Раздел3 НалБаза22="25000" СумНал22="5500"/>
      <КнигаПрод>
        <КнПродСтр КодВидОпер="01" СтоимПродСФБезНДС22="25000.00" СумНДССФ22="5500.00"/>
      </КнигаПрод>
    </НДС>
  </Документ>
</Файл>"#;
    let (nds_win1251, _, unmapped_nds) = WINDOWS_1251.encode(nds_utf8);
    assert!(!unmapped_nds);
    let nds_report = validate_xml_xsd(&nds_win1251, &catalog, &opts).map_err(|e| e.to_string())?;
    assert!(nds_report.valid);
    assert_eq!(nds_report.schema_id, "NO_NDS");
    assert_eq!(nds_report.format_version, "5.12");

    // 3. Negative GNIVC N(19.2) violation: 3 fractional digits (`30500.123`)
    let bad_upd = upd_utf8.replace("30500.00", "30500.123");
    let (bad_upd_win, _, _) = WINDOWS_1251.encode(&bad_upd);
    let bad_upd_err = validate_xml_xsd(&bad_upd_win, &catalog, &opts)
        .err()
        .ok_or_else(|| "expected N(19.2) violation".to_owned())?;
    assert_eq!(
        bad_upd_err.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // 4. Negative GNIVC T(=20) KBK violation: 19 digits instead of 20
    let bad_nds = nds_utf8.replace("18210301000011000110", "1821030100001100011");
    let (bad_nds_win, _, _) = WINDOWS_1251.encode(&bad_nds);
    let bad_nds_report =
        validate_xml_xsd_with_report(&bad_nds_win, &catalog, &opts).map_err(|e| e.to_string())?;
    assert!(!bad_nds_report.valid);
    assert!(
        bad_nds_report
            .violations
            .iter()
            .any(|v| v.target == "КБК" && v.code == "GNIVC_LEXICAL")
    );
    let bad_nds_err = validate_xml_xsd(&bad_nds_win, &catalog, &opts)
        .err()
        .ok_or_else(|| "expected KBK T(=20) violation".to_owned())?;
    assert_eq!(
        bad_nds_err.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    Ok(())
}

#[test]
fn client_bank_1c_autodetects_win1251_cp866_and_utf8() -> Result<(), String> {
    let template = |enc_label: &str| {
        format!(
            "1CClientBankExchange\r\n\
ВерсияФормата=1.03\r\n\
Кодировка={enc_label}\r\n\
Отправитель=Бухгалтерия предприятия\r\n\
Получатель=АйФина 2.0\r\n\
СекцияДокумент=Платежное поручение\r\n\
Номер=105\r\n\
Дата=01.04.2026\r\n\
Сумма=125430.55\r\n\
Плательщик=ООО Ромашка\r\n\
КонецДокумента\r\n\
КонецФайла\r\n"
        )
    };

    // Windows-1251
    let win_src = template("Windows");
    let (win_bytes, _, _) = WINDOWS_1251.encode(&win_src);
    let doc_win = parse_client_bank_1c(&win_bytes).map_err(|e| e.to_string())?;
    assert_eq!(doc_win.encoding, DetectedEncoding::Windows1251);
    assert_eq!(doc_win.format_version.as_deref(), Some("1.03"));
    assert_eq!(doc_win.documents.len(), 1);
    assert_eq!(doc_win.documents[0].amount_minor, Some(12_543_055));
    assert_eq!(
        doc_win.documents[0]
            .fields
            .get("Плательщик")
            .map(String::as_str),
        Some("ООО Ромашка")
    );

    // IBM866 (DOS)
    let dos_src = template("DOS");
    let (dos_bytes, _, _) = IBM866.encode(&dos_src);
    let doc_dos = parse_client_bank_1c(&dos_bytes).map_err(|e| e.to_string())?;
    assert_eq!(doc_dos.encoding, DetectedEncoding::Ibm866);
    assert_eq!(doc_dos.documents.len(), 1);
    assert_eq!(doc_dos.documents[0].amount_minor, Some(12_543_055));

    // Heuristic without `Кодировка=` directive for CP866
    let no_dir_dos = template("DOS").replace("Кодировка=DOS\r\n", "");
    let (no_dir_dos_bytes, _, _) = IBM866.encode(&no_dir_dos);
    let dec_dos = decode_client_bank_1c(&no_dir_dos_bytes).map_err(|e| e.to_string())?;
    assert_eq!(dec_dos.encoding, DetectedEncoding::Ibm866);
    assert!(dec_dos.decoded_utf8.contains("ООО Ромашка"));

    // UTF-8
    let utf8_text = template("UTF-8");
    let doc_utf8 = parse_client_bank_1c(utf8_text.as_bytes()).map_err(|e| e.to_string())?;
    assert_eq!(doc_utf8.encoding, DetectedEncoding::Utf8);
    assert_eq!(doc_utf8.documents[0].amount_minor, Some(12_543_055));
    Ok(())
}

#[test]
fn afmig_streaming_unpack_verifies_digests_and_enterprise_data() -> Result<(), String> {
    let jsonl = b"{\"account\":\"51\",\"debit_minor\":100000,\"credit_minor\":0}\n{\"account\":\"62.01\",\"debit_minor\":50000,\"credit_minor\":0}\n";
    let ed_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Message xmlns:msg="http://www.1c.ru/SSL/Exchange/Message">
  <Header><Format>http://v8.1c.ru/edi/edi_stnd/EnterpriseData/1.16</Format></Header>
  <Body>
    <Документ.РеализацияТоваровУслуг/>
    <Справочник.Контрагенты/>
  </Body>
</Message>"#
        .as_bytes();

    // Also test deceptive UTF-8 header with CP1251 Cyrillic payload + control char 0x07 (ADR-055).
    let (deceptive_body, _, _) = WINDOWS_1251.encode(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Message><Header><Format>1.18</Format></Header><Body><Справочник>\x07ООО Ромашка</Справочник></Body></Message>",
    );
    let decoded_lenient = decode_xml_1c_lenient(&deceptive_body).map_err(|e| e.to_string())?;
    assert_eq!(decoded_lenient.encoding, DetectedEncoding::Windows1251);
    assert_eq!(decoded_lenient.sanitized_control_bytes, 1);
    let ed_summary = inspect_enterprise_data_xml(&deceptive_body).map_err(|e| e.to_string())?;
    assert_eq!(ed_summary.format_version, "1.18");
    assert_eq!(ed_summary.object_count, 1);

    let jsonl_sha = hex::encode(Sha256::digest(jsonl));
    let jsonl_b3 = blake3::hash(jsonl).to_hex().to_string();
    let xml_sha = hex::encode(Sha256::digest(ed_xml));

    let manifest = format!(
        r#"{{
  "schema": "aifina.afmig.v1",
  "donor_topology": "ACCOUNTING_SINGLE",
  "files": [
    {{ "path": "opening_balances/osv.jsonl", "sha256": "{jsonl_sha}", "blake3": "{jsonl_b3}", "bytes": {} }},
    {{ "path": "enterprise/ed.xml", "sha256": "{xml_sha}", "bytes": {} }}
  ]
}}"#,
        jsonl.len(),
        ed_xml.len()
    );

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        writer
            .start_file("manifest.json", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        writer
            .write_all(manifest.as_bytes())
            .map_err(|e| e.to_string())?;
        writer
            .start_file("opening_balances/osv.jsonl", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        writer.write_all(jsonl).map_err(|e| e.to_string())?;
        writer
            .start_file("enterprise/ed.xml", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        writer.write_all(ed_xml).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }

    let report = unpack_afmig_bytes(cursor.get_ref(), &AfmigUnpackPolicy::default())
        .map_err(|e| e.to_string())?;
    assert_eq!(report.manifest_schema, "aifina.afmig.v1");
    assert_eq!(report.chunks.len(), 2);
    assert_eq!(report.chunks[0].record_count, 2);
    assert_eq!(report.chunks[1].record_count, 2);
    assert_eq!(
        report.chunks[1].enterprise_data_version.as_deref(),
        Some("1.16")
    );

    // Tampered manifest digest -> status 61
    let bad_manifest = manifest.replace(
        &jsonl_sha,
        "0000000000000000000000000000000000000000000000000000000000000000",
    );
    let mut bad_cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut bad_cursor);
        writer
            .start_file("manifest.json", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        writer
            .write_all(bad_manifest.as_bytes())
            .map_err(|e| e.to_string())?;
        writer
            .start_file("opening_balances/osv.jsonl", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        writer.write_all(jsonl).map_err(|e| e.to_string())?;
        writer
            .start_file("enterprise/ed.xml", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        writer.write_all(ed_xml).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    let bad_err = unpack_afmig_bytes(bad_cursor.get_ref(), &AfmigUnpackPolicy::default())
        .err()
        .ok_or_else(|| "expected SHA-256 mismatch error".to_owned())?;
    assert_eq!(
        bad_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );
    Ok(())
}

/// Builds a minimal valid `.xlsx` workbook in memory, optionally injecting `xl/vbaProject.bin`.
fn build_minimal_xlsx(include_vba_macro: bool) -> Result<Vec<u8>, String> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default();

        w.start_file("[Content_Types].xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        )
        .map_err(|e| e.to_string())?;

        w.start_file("_rels/.rels", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        )
        .map_err(|e| e.to_string())?;

        w.start_file("xl/workbook.xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="OSV" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        )
        .map_err(|e| e.to_string())?;

        w.start_file("xl/_rels/workbook.xml.rels", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        )
        .map_err(|e| e.to_string())?;

        w.start_file("xl/worksheets/sheet1.xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Account</t></is></c>
      <c r="B1"><v>12345.67</v></c>
    </row>
  </sheetData>
</worksheet>"#,
        )
        .map_err(|e| e.to_string())?;

        if include_vba_macro {
            w.start_file("xl/vbaProject.bin", opts)
                .map_err(|e| e.to_string())?;
            w.write_all(b"VBA_MACRO_PAYLOAD")
                .map_err(|e| e.to_string())?;
        }

        w.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

#[test]
fn calamine_parses_exact_decimal_minor_units_and_blocks_macros() -> Result<(), String> {
    let xlsx = build_minimal_xlsx(false)?;
    let parsed =
        parse_calamine_bytes(&xlsx, &CalamineParseOptions::default()).map_err(|e| e.to_string())?;
    assert_eq!(parsed.sheets.len(), 1);
    assert_eq!(parsed.sheets[0].name, "OSV");
    assert_eq!(parsed.total_rows, 1);
    assert_eq!(
        parsed.sheets[0].rows[0].cells[1].value,
        CellValue::Decimal {
            decimal_str: "12345.67".to_owned(),
            minor_units_i64: Some(1_234_567),
        }
    );

    let macro_xlsx = build_minimal_xlsx(true)?;
    let err = parse_calamine_bytes(&macro_xlsx, &CalamineParseOptions::default())
        .err()
        .ok_or_else(|| "expected macro binary rejection".to_owned())?;
    assert_eq!(
        err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );
    Ok(())
}
