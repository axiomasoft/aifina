//! End-to-end integration tests for `aifina-xml-xsd` (P1.3 §4.1):
//! - Anti-Zip-bomb guard (150 MiB bomb with forged 1 KiB header, `../../evil.xml`, symlink)
//! - XXE / `<!DOCTYPE` / `<!ENTITY` / external `schemaLocation` & `xs:import` rejection
//! - Offline XSD validation of `windows-1251` УПД 5.03 (with line 5б) and НДС 5.12 + GNIVC errors
//! - `1CClientBankExchange 1.03` autodetect across `windows-1251`, `CP866`, and `UTF-8`
//! - `.afmig` streaming unpacker (SHA-256/BLAKE3 + `EnterpriseData 1.16`) & `calamine` `.xlsx`

use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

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
    parse_client_bank_1c, unpack_afmig_bytes, unpack_afmig_file_to_staging_dir,
    unpack_afmig_to_staging_dir, validate_xml_xsd, validate_xml_xsd_with_report,
    xsd_offline_validator::compile_raw_xsd_bytes,
};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn make_temp_test_dir(label: &str) -> Result<PathBuf, String> {
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("aifina_xml_{label}_{}_{seq}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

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
fn afmig_streaming_unpack_verifies_v1_schema_digests_symlink_guard_and_rollback()
-> Result<(), String> {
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

    // Blocker 4: Canonical `extraction-manifest.v1.schema.json` format!
    let manifest = format!(
        r#"{{
  "schema_version": "1.0.0",
  "package_format": "afmig/1",
  "extraction_id": "9f4b2c10-d83a-4e19-9a77-51c208e4b001",
  "extracted_at_utc": "2026-01-02T08:15:42.120Z",
  "extractor_version": "2.0.0",
  "donor_infobase": {{
    "config_name": "БухгалтерияПредприятия",
    "donor_topology": "ACCOUNTING_SINGLE"
  }},
  "files": [
    {{
      "archive_path": "opening_balances/osv.jsonl",
      "role": "CONTROL_OSV",
      "row_count": 2,
      "uncompressed_bytes": {},
      "sha256": "{jsonl_sha}",
      "blake3": "{jsonl_b3}",
      "sum_debit_minor_str": "150000",
      "sum_credit_minor_str": "0"
    }},
    {{
      "archive_path": "enterprise/ed.xml",
      "role": "NSI_COUNTERPARTIES",
      "row_count": 2,
      "uncompressed_bytes": {},
      "sha256": "{xml_sha}",
      "sum_debit_minor_str": "0",
      "sum_credit_minor_str": "0"
    }}
  ]
}}"#,
        jsonl.len(),
        ed_xml.len()
    );

    let build_zip =
        |manifest_str: &str, extra_undeclared: Option<(&str, &[u8])>| -> Result<Vec<u8>, String> {
            let mut cursor = Cursor::new(Vec::new());
            {
                let mut writer = ZipWriter::new(&mut cursor);
                writer
                    .start_file("manifest.json", SimpleFileOptions::default())
                    .map_err(|e| e.to_string())?;
                writer
                    .write_all(manifest_str.as_bytes())
                    .map_err(|e| e.to_string())?;
                writer
                    .start_file("opening_balances/osv.jsonl", SimpleFileOptions::default())
                    .map_err(|e| e.to_string())?;
                writer.write_all(jsonl).map_err(|e| e.to_string())?;
                writer
                    .start_file("enterprise/ed.xml", SimpleFileOptions::default())
                    .map_err(|e| e.to_string())?;
                writer.write_all(ed_xml).map_err(|e| e.to_string())?;
                if let Some((extra_name, extra_bytes)) = extra_undeclared {
                    writer
                        .start_file(extra_name, SimpleFileOptions::default())
                        .map_err(|e| e.to_string())?;
                    writer.write_all(extra_bytes).map_err(|e| e.to_string())?;
                }
                writer.finish().map_err(|e| e.to_string())?;
            }
            Ok(cursor.into_inner())
        };

    let good_zip = build_zip(&manifest, None)?;
    let report =
        unpack_afmig_bytes(&good_zip, &AfmigUnpackPolicy::default()).map_err(|e| e.to_string())?;
    assert_eq!(report.manifest_schema, "afmig/1@1.0.0");
    assert_eq!(report.chunks.len(), 2);
    assert_eq!(report.chunks[0].record_count, 2);
    assert_eq!(report.chunks[1].record_count, 2);
    assert_eq!(
        report.chunks[1].enterprise_data_version.as_deref(),
        Some("1.16")
    );

    // Major 8: Streaming directly from file path (`unpack_afmig_file_to_staging_dir`) works cleanly!
    let tmp_base = make_temp_test_dir("afmig_file_stream")?;
    let archive_path = tmp_base.join("export.afmig");
    let staging_ok = tmp_base.join("staging_ok");
    fs::write(&archive_path, &good_zip).map_err(|e| e.to_string())?;
    let file_report =
        unpack_afmig_file_to_staging_dir(&archive_path, &staging_ok, &AfmigUnpackPolicy::default())
            .map_err(|e| e.to_string())?;
    assert_eq!(file_report.chunks.len(), 2);
    assert!(staging_ok.join("opening_balances/osv.jsonl").exists());

    // Major 6a: Tampered manifest digest -> status 61 AND staging_dir MUST remain clean (atomic rollback)!
    let bad_manifest = manifest.replace(
        &jsonl_sha,
        "0000000000000000000000000000000000000000000000000000000000000000",
    );
    let bad_zip = build_zip(&bad_manifest, None)?;
    let staging_rollback = tmp_base.join("staging_rollback");
    let bad_err =
        unpack_afmig_to_staging_dir(&bad_zip, &staging_rollback, &AfmigUnpackPolicy::default())
            .err()
            .ok_or_else(|| "expected SHA-256 mismatch error".to_owned())?;
    assert_eq!(
        bad_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );
    assert!(
        !staging_rollback.join("opening_balances/osv.jsonl").exists(),
        "failed digest verification must leave zero unverified files in staging"
    );

    // Major 6b: Undeclared extra file in archive -> rejected with status 61!
    let undeclared_zip = build_zip(&manifest, Some(("sneaky/undeclared.jsonl", b"{}\n")))?;
    let und_err = unpack_afmig_bytes(&undeclared_zip, &AfmigUnpackPolicy::default())
        .err()
        .ok_or_else(|| "expected undeclared file rejection".to_owned())?;
    assert_eq!(
        und_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );

    // Major 6c: Manifest entry without ANY digest (neither sha256 nor blake3) -> rejected with status 61!
    let no_hash_manifest = format!(
        r#"{{
  "schema_version": "1.0.0",
  "package_format": "afmig/1",
  "files": [
    {{ "archive_path": "opening_balances/osv.jsonl", "uncompressed_bytes": {} }},
    {{ "archive_path": "enterprise/ed.xml", "sha256": "{xml_sha}" }}
  ]
}}"#,
        jsonl.len()
    );
    let no_hash_zip = build_zip(&no_hash_manifest, None)?;
    let no_hash_err = unpack_afmig_bytes(&no_hash_zip, &AfmigUnpackPolicy::default())
        .err()
        .ok_or_else(|| "expected missing digest rejection".to_owned())?;
    assert_eq!(
        no_hash_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );

    // Major 7: Pre-existing symlink at target filename inside staging_dir -> blocked with status 30
    // and victim file outside staging MUST remain untouched!
    #[cfg(unix)]
    {
        let victim_file = tmp_base.join("outside_victim.txt");
        fs::write(&victim_file, b"DO_NOT_OVERWRITE").map_err(|e| e.to_string())?;
        let staging_sym = tmp_base.join("staging_symlink");
        fs::create_dir_all(staging_sym.join("opening_balances")).map_err(|e| e.to_string())?;
        std::os::unix::fs::symlink(&victim_file, staging_sym.join("opening_balances/osv.jsonl"))
            .map_err(|e| e.to_string())?;

        let sym_err =
            unpack_afmig_to_staging_dir(&good_zip, &staging_sym, &AfmigUnpackPolicy::default())
                .err()
                .ok_or_else(|| "expected symlink target escape rejection".to_owned())?;
        assert_eq!(
            sym_err.ffi_status_code(),
            AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
        );
        assert_eq!(
            fs::read(&victim_file).map_err(|e| e.to_string())?,
            b"DO_NOT_OVERWRITE"
        );
    }

    // Round 2 Major 4: `require_manifest: false` MUST be rejected unconditionally (never commit unmanifested!).
    let mut unmanifested_buf = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut unmanifested_buf);
        w.start_file("opening_balances/osv.jsonl", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        w.write_all(jsonl).map_err(|e| e.to_string())?;
        w.finish().map_err(|e| e.to_string())?;
    }
    let unmanifested_zip = unmanifested_buf.into_inner();
    let bypass_policy = AfmigUnpackPolicy {
        require_manifest: false,
        ..AfmigUnpackPolicy::default()
    };
    let unman_err = unpack_afmig_bytes(&unmanifested_zip, &bypass_policy)
        .err()
        .ok_or_else(|| "require_manifest=false must be rejected".to_owned())?;
    assert_eq!(
        unman_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );

    // Major 9: Sub-64KiB high-ratio ZIP bomb (32 KiB zeros -> ~60 bytes) MUST be rejected with
    // status 30, AND an inflated caller policy (u64::MAX / usize::MAX / 999_999) MUST be clamped!
    let small_bomb = build_forged_zip_bomb(32 * 1024, 128)?;
    let inflated_policy = AfmigUnpackPolicy {
        max_unpacked_bytes: u64::MAX,
        max_compression_ratio: 999_999,
        max_entries: usize::MAX,
        require_manifest: true,
    };
    let bomb_err = unpack_afmig_bytes(&small_bomb, &inflated_policy)
        .err()
        .ok_or_else(|| {
            "expected sub-64KiB high-ratio bomb rejection despite inflated policy".to_owned()
        })?;
    assert_eq!(
        bomb_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    let _ = fs::remove_dir_all(&tmp_base);
    Ok(())
}

#[test]
fn offline_xsd_compiler_enforces_named_types_refs_restrictions_max_occurs_and_unknown_children()
-> Result<(), String> {
    // Major 4: XSD with named complexType, named simpleType restriction, element type/ref,
    // required attribute on named root type, maxOccurs="1" child, and strict children.
    let raw_xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:simpleType name="InnType">
    <xs:restriction base="xs:string">
      <xs:pattern value="\d{10}"/>
    </xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="AmountType">
    <xs:restriction base="xs:decimal">
      <xs:totalDigits value="10"/>
      <xs:fractionDigits value="2"/>
      <xs:minInclusive value="0.00"/>
    </xs:restriction>
  </xs:simpleType>
  <xs:element name="Header" type="HeaderType"/>
  <xs:complexType name="HeaderType">
    <xs:attribute name="Inn" type="InnType" use="required"/>
  </xs:complexType>
  <xs:complexType name="RootDocType">
    <xs:sequence>
      <xs:element ref="Header" minOccurs="1" maxOccurs="1"/>
      <xs:element name="Amount" type="AmountType" minOccurs="1" maxOccurs="1"/>
    </xs:sequence>
    <xs:attribute name="DocVersion" use="required">
      <xs:simpleType>
        <xs:restriction base="xs:string">
          <xs:enumeration value="5.03"/>
        </xs:restriction>
      </xs:simpleType>
    </xs:attribute>
  </xs:complexType>
  <xs:element name="RootDoc" type="RootDocType"/>
</xs:schema>"#;

    let catalog = XsdCatalogPack::from_bytes(raw_xsd).map_err(|e| e.to_string())?;
    let opts = XsdValidationOptions::default();

    // 1. Valid XML passes.
    let valid_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<RootDoc DocVersion="5.03">
  <Header Inn="7707083893"/>
  <Amount>1250.50</Amount>
</RootDoc>"#;
    let ok_rep = validate_xml_xsd(valid_xml, &catalog, &opts).map_err(|e| e.to_string())?;
    assert!(ok_rep.valid);

    // 2. Missing required attribute from named root complexType -> status 32!
    let missing_root_attr = br#"<?xml version="1.0" encoding="UTF-8"?>
<RootDoc>
  <Header Inn="7707083893"/>
  <Amount>1250.50</Amount>
</RootDoc>"#;
    let err1 = validate_xml_xsd(missing_root_attr, &catalog, &opts)
        .err()
        .ok_or_else(|| "expected missing named-type root attr violation".to_owned())?;
    assert_eq!(err1.ffi_status_code(), AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION);

    // 3. Unknown child element -> status 32!
    let unknown_child = br#"<?xml version="1.0" encoding="UTF-8"?>
<RootDoc DocVersion="5.03">
  <Header Inn="7707083893"/>
  <Amount>1250.50</Amount>
  <SneakyExtra/>
</RootDoc>"#;
    let rep_unknown =
        validate_xml_xsd_with_report(unknown_child, &catalog, &opts).map_err(|e| e.to_string())?;
    assert!(!rep_unknown.valid);
    assert!(
        rep_unknown
            .violations
            .iter()
            .any(|v| v.code == "UNEXPECTED_CHILD")
    );

    // 4. Repeated element violating maxOccurs="1" -> status 32!
    let dup_child = br#"<?xml version="1.0" encoding="UTF-8"?>
<RootDoc DocVersion="5.03">
  <Header Inn="7707083893"/>
  <Header Inn="7707083893"/>
  <Amount>1250.50</Amount>
</RootDoc>"#;
    let rep_dup =
        validate_xml_xsd_with_report(dup_child, &catalog, &opts).map_err(|e| e.to_string())?;
    assert!(!rep_dup.valid);
    assert!(
        rep_dup
            .violations
            .iter()
            .any(|v| v.code == "MAX_OCCURS_EXCEEDED")
    );

    // 5. SimpleType restriction violation on ref'd element attribute (`Inn` pattern `\d{10}`) -> status 32!
    let bad_inn = br#"<?xml version="1.0" encoding="UTF-8"?>
<RootDoc DocVersion="5.03">
  <Header Inn="ABC"/>
  <Amount>1250.50</Amount>
</RootDoc>"#;
    let err_inn = validate_xml_xsd(bad_inn, &catalog, &opts)
        .err()
        .ok_or_else(|| "expected simpleType pattern violation".to_owned())?;
    assert_eq!(
        err_inn.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // 6. SimpleType fractionDigits violation on element text (`1250.555`) -> status 32!
    let bad_amt = br#"<?xml version="1.0" encoding="UTF-8"?>
<RootDoc DocVersion="5.03">
  <Header Inn="7707083893"/>
  <Amount>1250.555</Amount>
</RootDoc>"#;
    let err_amt = validate_xml_xsd(bad_amt, &catalog, &opts)
        .err()
        .ok_or_else(|| "expected simpleType fractionDigits violation".to_owned())?;
    assert_eq!(
        err_amt.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // Round 2 Major 3: Required xs:choice rejects empty element; nested xs:choice inside
    // xs:sequence preserves parent sequence ordering AND required sibling checks!
    let choice_xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="Order">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="Head" minOccurs="1" maxOccurs="1"/>
        <xs:choice minOccurs="1" maxOccurs="1">
          <xs:element name="Org" minOccurs="1" maxOccurs="1"/>
          <xs:element name="Person" minOccurs="1" maxOccurs="1"/>
        </xs:choice>
        <xs:element name="Tail" minOccurs="1" maxOccurs="1"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let choice_schema = compile_raw_xsd_bytes(choice_xsd).map_err(|e| e.to_string())?;
    let mut choice_cat = XsdCatalogPack::default();
    choice_cat
        .schemas
        .insert("CHOICE@1.0".to_owned(), choice_schema);
    let choice_opts = XsdValidationOptions {
        schema_key: Some("CHOICE@1.0".to_owned()),
        extract_cells: false,
    };

    // Valid order with one choice branch -> OK.
    let ok_choice = br#"<?xml version="1.0" encoding="UTF-8"?><Order><Head/><Org/><Tail/></Order>"#;
    let rep_ok =
        validate_xml_xsd(ok_choice, &choice_cat, &choice_opts).map_err(|e| e.to_string())?;
    assert!(rep_ok.valid);

    // Missing required xs:choice (neither Org nor Person) -> status 32 CHOICE_VIOLATION!
    let empty_choice = br#"<?xml version="1.0" encoding="UTF-8"?><Order><Head/><Tail/></Order>"#;
    let err_empty_choice = validate_xml_xsd(empty_choice, &choice_cat, &choice_opts)
        .err()
        .ok_or_else(|| "missing required xs:choice branch must fail".to_owned())?;
    assert_eq!(
        err_empty_choice.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // Both branches present -> status 32 CHOICE_VIOLATION!
    let both_choice =
        br#"<?xml version="1.0" encoding="UTF-8"?><Order><Head/><Org/><Person/><Tail/></Order>"#;
    let err_both_choice = validate_xml_xsd(both_choice, &choice_cat, &choice_opts)
        .err()
        .ok_or_else(|| "multiple mutually exclusive xs:choice branches must fail".to_owned())?;
    assert_eq!(
        err_both_choice.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // Parent sequence out-of-order (Tail before Org) MUST STILL fail despite nested xs:choice!
    let bad_seq = br#"<?xml version="1.0" encoding="UTF-8"?><Order><Head/><Tail/><Org/></Order>"#;
    let err_bad_seq = validate_xml_xsd(bad_seq, &choice_cat, &choice_opts)
        .err()
        .ok_or_else(|| "out-of-order sibling after nested xs:choice must fail".to_owned())?;
    assert_eq!(
        err_bad_seq.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // Missing required sibling Head MUST STILL fail despite nested xs:choice!
    let missing_head = br#"<?xml version="1.0" encoding="UTF-8"?><Order><Org/><Tail/></Order>"#;
    let err_missing_head = validate_xml_xsd(missing_head, &choice_cat, &choice_opts)
        .err()
        .ok_or_else(|| {
            "missing required sibling alongside nested xs:choice must fail".to_owned()
        })?;
    assert_eq!(
        err_missing_head.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // Top-level required xs:choice with completely empty element -> status 32!
    let top_choice_xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="Pick">
    <xs:complexType>
      <xs:choice>
        <xs:element name="Left"/>
        <xs:element name="Right"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let top_schema = compile_raw_xsd_bytes(top_choice_xsd).map_err(|e| e.to_string())?;
    let mut top_cat = XsdCatalogPack::default();
    top_cat.schemas.insert("TOP@1.0".to_owned(), top_schema);
    let top_opts = XsdValidationOptions {
        schema_key: Some("TOP@1.0".to_owned()),
        extract_cells: false,
    };
    let err_top_empty = validate_xml_xsd(b"<?xml version=\"1.0\"?><Pick/>", &top_cat, &top_opts)
        .err()
        .ok_or_else(|| "empty element must fail required top-level xs:choice".to_owned())?;
    assert_eq!(
        err_top_empty.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // Round 3 Major 2: xs:choice with maxOccurs="1" whose selected branch allows maxOccurs="2"
    // MUST accept two <A/> elements in a row while still rejecting <A/><A/><A/> and <A/><B/>.
    let repeat_branch_xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="PickRepeat">
    <xs:complexType>
      <xs:choice minOccurs="1" maxOccurs="1">
        <xs:element name="A" type="xs:string" minOccurs="1" maxOccurs="2"/>
        <xs:element name="B" type="xs:string" minOccurs="1" maxOccurs="1"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let rep_schema = compile_raw_xsd_bytes(repeat_branch_xsd).map_err(|e| e.to_string())?;
    let mut rep_cat = XsdCatalogPack::default();
    rep_cat
        .schemas
        .insert("PICK_REPEAT@1.0".to_owned(), rep_schema);
    let rep_opts = XsdValidationOptions {
        schema_key: Some("PICK_REPEAT@1.0".to_owned()),
        extract_cells: false,
    };

    let two_a = validate_xml_xsd(
        b"<?xml version=\"1.0\"?><PickRepeat><A>1</A><A>2</A></PickRepeat>",
        &rep_cat,
        &rep_opts,
    )
    .map_err(|e| e.to_string())?;
    assert!(two_a.valid);

    let three_a = validate_xml_xsd(
        b"<?xml version=\"1.0\"?><PickRepeat><A>1</A><A>2</A><A>3</A></PickRepeat>",
        &rep_cat,
        &rep_opts,
    )
    .err()
    .ok_or_else(|| "three <A/> elements must violate branch maxOccurs=2".to_owned())?;
    assert_eq!(
        three_a.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    let mixed_ab = validate_xml_xsd(
        b"<?xml version=\"1.0\"?><PickRepeat><A>1</A><B>2</B></PickRepeat>",
        &rep_cat,
        &rep_opts,
    )
    .err()
    .ok_or_else(|| "mixing <A/> and <B/> must violate choice maxOccurs=1".to_owned())?;
    assert_eq!(
        mixed_ab.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // Round 4 Major: xs:choice with maxOccurs="2" whose branch A allows maxOccurs="2"
    // MUST account for child order so <A/><A/><B/> passes (2 selections: [A,A] + [B])
    // while <A/><B/><A/> is rejected (3 selections: [A] + [B] + [A] > maxOccurs=2).
    let ordered_choice_xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="PickOrdered">
    <xs:complexType>
      <xs:choice minOccurs="1" maxOccurs="2">
        <xs:element name="A" type="xs:string" minOccurs="1" maxOccurs="2"/>
        <xs:element name="B" type="xs:string" minOccurs="1" maxOccurs="1"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let ord_schema = compile_raw_xsd_bytes(ordered_choice_xsd).map_err(|e| e.to_string())?;
    let mut ord_cat = XsdCatalogPack::default();
    ord_cat
        .schemas
        .insert("PICK_ORDERED@1.0".to_owned(), ord_schema);
    let ord_opts = XsdValidationOptions {
        schema_key: Some("PICK_ORDERED@1.0".to_owned()),
        extract_cells: false,
    };

    let aab_ok = validate_xml_xsd(
        b"<?xml version=\"1.0\"?><PickOrdered><A>1</A><A>2</A><B>3</B></PickOrdered>",
        &ord_cat,
        &ord_opts,
    )
    .map_err(|e| e.to_string())?;
    assert!(aab_ok.valid);

    let aba_err = validate_xml_xsd(
        b"<?xml version=\"1.0\"?><PickOrdered><A>1</A><B>2</B><A>3</A></PickOrdered>",
        &ord_cat,
        &ord_opts,
    )
    .err()
    .ok_or_else(|| {
        "interleaved <A/><B/><A/> must count as 3 selections and violate choice maxOccurs=2"
            .to_owned()
    })?;
    assert_eq!(
        aba_err.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    let aba_report = validate_xml_xsd_with_report(
        b"<?xml version=\"1.0\"?><PickOrdered><A>1</A><B>2</B><A>3</A></PickOrdered>",
        &ord_cat,
        &ord_opts,
    )
    .map_err(|e| e.to_string())?;
    assert!(!aba_report.valid);
    assert!(
        aba_report
            .violations
            .iter()
            .any(|v| v.code == "CHOICE_VIOLATION"),
        "expected CHOICE_VIOLATION for interleaved <A/><B/><A/>, got: {:?}",
        aba_report.violations
    );

    // Round 5 Major: composite xs:sequence branch inside xs:choice with maxOccurs="2"
    // MUST respect element order within the branch so after <B/> a following <A/> starts
    // a new selection of the same branch:
    // - <A/><A/><B/><A/><B/> => 2 selections ([A,A,B] + [A,B]) => valid
    // - <A/><B/><A/><B/><A/> => 3 selections ([A,B] + [A,B] + [A]) => rejected (CHOICE_VIOLATION)
    let seq_branch_choice_xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="PickSeqBranch">
    <xs:complexType>
      <xs:choice minOccurs="1" maxOccurs="2">
        <xs:sequence>
          <xs:element name="A" type="xs:string" minOccurs="1" maxOccurs="2"/>
          <xs:element name="B" type="xs:string" minOccurs="0" maxOccurs="1"/>
        </xs:sequence>
        <xs:element name="C" type="xs:string" minOccurs="1" maxOccurs="1"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let seq_branch_schema =
        compile_raw_xsd_bytes(seq_branch_choice_xsd).map_err(|e| e.to_string())?;
    let mut seq_branch_cat = XsdCatalogPack::default();
    seq_branch_cat
        .schemas
        .insert("PICK_SEQ_BRANCH@1.0".to_owned(), seq_branch_schema);
    let seq_branch_opts = XsdValidationOptions {
        schema_key: Some("PICK_SEQ_BRANCH@1.0".to_owned()),
        extract_cells: false,
    };

    let aabab_ok = validate_xml_xsd(
        b"<?xml version=\"1.0\"?><PickSeqBranch><A>1</A><A>2</A><B>3</B><A>4</A><B>5</B></PickSeqBranch>",
        &seq_branch_cat,
        &seq_branch_opts,
    )
    .map_err(|e| e.to_string())?;
    assert!(aabab_ok.valid);

    let ababa_err = validate_xml_xsd(
        b"<?xml version=\"1.0\"?><PickSeqBranch><A>1</A><B>2</B><A>3</A><B>4</B><A>5</A></PickSeqBranch>",
        &seq_branch_cat,
        &seq_branch_opts,
    )
    .err()
    .ok_or_else(|| {
        "composite sequence branch <A/><B/><A/><B/><A/> must count as 3 selections and violate choice maxOccurs=2"
            .to_owned()
    })?;
    assert_eq!(
        ababa_err.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    let ababa_report = validate_xml_xsd_with_report(
        b"<?xml version=\"1.0\"?><PickSeqBranch><A>1</A><B>2</B><A>3</A><B>4</B><A>5</A></PickSeqBranch>",
        &seq_branch_cat,
        &seq_branch_opts,
    )
    .map_err(|e| e.to_string())?;
    assert!(!ababa_report.valid);
    assert!(
        ababa_report
            .violations
            .iter()
            .any(|v| v.code == "CHOICE_VIOLATION"),
        "expected CHOICE_VIOLATION for <A/><B/><A/><B/><A/>, got: {:?}",
        ababa_report.violations
    );

    Ok(())
}

#[test]
fn xs_choice_dp_accepts_abab_and_rejects_aabb() -> Result<(), String> {
    let xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="Root">
    <xs:complexType>
      <xs:choice minOccurs="1" maxOccurs="2">
        <xs:sequence>
          <xs:element name="A" type="xs:string" minOccurs="1" maxOccurs="1"/>
          <xs:element name="B" type="xs:string" minOccurs="1" maxOccurs="1"/>
        </xs:sequence>
        <xs:element name="C" type="xs:string" minOccurs="1" maxOccurs="1"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let schema = compile_raw_xsd_bytes(xsd).map_err(|e| e.to_string())?;
    let mut catalog = XsdCatalogPack::default();
    catalog
        .schemas
        .insert("CHOICE_ABAB@1.0".to_owned(), schema);
    let opts = XsdValidationOptions {
        schema_key: Some("CHOICE_ABAB@1.0".to_owned()),
        extract_cells: false,
    };

    // A B A B => 2 valid selections ([A, B] + [A, B]) => accepted
    let abab_ok = validate_xml_xsd(
        b"<?xml version=\"1.0\"?><Root><A>1</A><B>2</B><A>3</A><B>4</B></Root>",
        &catalog,
        &opts,
    )
    .map_err(|e| e.to_string())?;
    assert!(abab_ok.valid);

    // A A B B => cannot be partitioned into valid [A, B] selections => rejected
    let aabb_err = validate_xml_xsd(
        b"<?xml version=\"1.0\"?><Root><A>1</A><A>2</A><B>3</B><B>4</B></Root>",
        &catalog,
        &opts,
    )
    .err()
    .ok_or_else(|| "A A B B must not match choice of sequence(A[1..1], B[1..1])".to_owned())?;
    assert_eq!(
        aabb_err.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    let aabb_report = validate_xml_xsd_with_report(
        b"<?xml version=\"1.0\"?><Root><A>1</A><A>2</A><B>3</B><B>4</B></Root>",
        &catalog,
        &opts,
    )
    .map_err(|e| e.to_string())?;
    assert!(!aabb_report.valid);
    assert!(
        aabb_report
            .violations
            .iter()
            .any(|v| v.code == "CHOICE_VIOLATION"),
        "expected CHOICE_VIOLATION for A A B B, got: {:?}",
        aabb_report.violations
    );

    Ok(())
}

#[test]
fn xs_choice_sparse_dp_handles_100k_elements_without_oom_and_preserves_count_gaps()
-> Result<(), String> {
    // 1. 100k elements with `maxOccurs="50000"` (exercises the bounded sparse DP directly) and
    //    `maxOccurs="100000"` (previously allocated ~1.25 GiB for the dense O(N * maxOccurs) bitset).
    let xsd_50k = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="BigRoot">
    <xs:complexType>
      <xs:choice minOccurs="1" maxOccurs="50000">
        <xs:sequence>
          <xs:element name="A" type="xs:string" minOccurs="1" maxOccurs="1"/>
          <xs:element name="B" type="xs:string" minOccurs="1" maxOccurs="1"/>
        </xs:sequence>
        <xs:element name="C" type="xs:string" minOccurs="1" maxOccurs="1"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let schema_50k = compile_raw_xsd_bytes(xsd_50k).map_err(|e| e.to_string())?;
    let mut catalog = XsdCatalogPack::default();
    catalog
        .schemas
        .insert("BIG_CHOICE_50K@1.0".to_owned(), schema_50k);
    let opts_50k = XsdValidationOptions {
        schema_key: Some("BIG_CHOICE_50K@1.0".to_owned()),
        extract_cells: false,
    };

    // 50,000 <A/><B/> pairs = 100,000 child elements -> exactly 50,000 choice selections (valid).
    let mut ok_xml = String::with_capacity(50_000 * 14 + 64);
    ok_xml.push_str("<?xml version=\"1.0\"?><BigRoot>");
    for _ in 0..50_000 {
        ok_xml.push_str("<A/><B/>");
    }
    ok_xml.push_str("</BigRoot>");
    let rep_50k =
        validate_xml_xsd(ok_xml.as_bytes(), &catalog, &opts_50k).map_err(|e| e.to_string())?;
    assert!(rep_50k.valid);

    // 50,001 <A/><B/> pairs = 100,002 child elements -> 50,001 selections > maxOccurs=50000 (rejected).
    let mut over_xml = String::with_capacity(50_001 * 14 + 64);
    over_xml.push_str("<?xml version=\"1.0\"?><BigRoot>");
    for _ in 0..50_001 {
        over_xml.push_str("<A/><B/>");
    }
    over_xml.push_str("</BigRoot>");
    let err_over = validate_xml_xsd(over_xml.as_bytes(), &catalog, &opts_50k)
        .err()
        .ok_or_else(|| "50,001 selections must exceed maxOccurs=50000".to_owned())?;
    assert_eq!(
        err_over.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    // 100,000 <A/> elements with maxOccurs="100000" (would be 1.25 GiB with dense N * maxOccurs).
    let xsd_100k = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="BigSingle">
    <xs:complexType>
      <xs:choice minOccurs="1" maxOccurs="100000">
        <xs:element name="A" type="xs:string" minOccurs="1" maxOccurs="1"/>
        <xs:element name="B" type="xs:string" minOccurs="1" maxOccurs="1"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let schema_100k = compile_raw_xsd_bytes(xsd_100k).map_err(|e| e.to_string())?;
    catalog
        .schemas
        .insert("BIG_CHOICE_100K@1.0".to_owned(), schema_100k);
    let opts_100k = XsdValidationOptions {
        schema_key: Some("BIG_CHOICE_100K@1.0".to_owned()),
        extract_cells: false,
    };
    let mut xml_100k = String::with_capacity(100_000 * 4 + 64);
    xml_100k.push_str("<?xml version=\"1.0\"?><BigSingle>");
    for _ in 0..100_000 {
        xml_100k.push_str("<A/>");
    }
    xml_100k.push_str("</BigSingle>");
    let rep_100k = validate_xml_xsd(xml_100k.as_bytes(), &catalog, &opts_100k)
        .map_err(|e| e.to_string())?;
    assert!(rep_100k.valid);

    // 2. Non-contiguous reachable count gap: for `<A/><B/><C/>`, reachable counts are {1, 3} (no 2).
    //    `minOccurs="2" maxOccurs="2"` MUST reject, while `minOccurs="1" maxOccurs="2"` MUST accept.
    let xsd_gap_exact2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="Gap">
    <xs:complexType>
      <xs:choice minOccurs="2" maxOccurs="2">
        <xs:sequence>
          <xs:element name="A" type="xs:string"/>
          <xs:element name="B" type="xs:string"/>
          <xs:element name="C" type="xs:string"/>
        </xs:sequence>
        <xs:element name="A" type="xs:string"/>
        <xs:element name="B" type="xs:string"/>
        <xs:element name="C" type="xs:string"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let schema_gap2 = compile_raw_xsd_bytes(xsd_gap_exact2).map_err(|e| e.to_string())?;
    catalog
        .schemas
        .insert("GAP_EXACT_2@1.0".to_owned(), schema_gap2);
    let gap_xml = b"<?xml version=\"1.0\"?><Gap><A/><B/><C/></Gap>";
    let err_gap2 = validate_xml_xsd(
        gap_xml,
        &catalog,
        &XsdValidationOptions {
            schema_key: Some("GAP_EXACT_2@1.0".to_owned()),
            extract_cells: false,
        },
    )
    .err()
    .ok_or_else(|| "reachable counts {1, 3} must not satisfy minOccurs=2 maxOccurs=2".to_owned())?;
    assert_eq!(
        err_gap2.ffi_status_code(),
        AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    );

    let xsd_gap_1_to_2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="Gap">
    <xs:complexType>
      <xs:choice minOccurs="1" maxOccurs="2">
        <xs:sequence>
          <xs:element name="A" type="xs:string"/>
          <xs:element name="B" type="xs:string"/>
          <xs:element name="C" type="xs:string"/>
        </xs:sequence>
        <xs:element name="A" type="xs:string"/>
        <xs:element name="B" type="xs:string"/>
        <xs:element name="C" type="xs:string"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let schema_gap12 = compile_raw_xsd_bytes(xsd_gap_1_to_2).map_err(|e| e.to_string())?;
    catalog
        .schemas
        .insert("GAP_1_TO_2@1.0".to_owned(), schema_gap12);
    let rep_gap12 = validate_xml_xsd(
        gap_xml,
        &catalog,
        &XsdValidationOptions {
            schema_key: Some("GAP_1_TO_2@1.0".to_owned()),
            extract_cells: false,
        },
    )
    .map_err(|e| e.to_string())?;
    assert!(rep_gap12.valid);

    Ok(())
}

/// Builds a minimal valid `.xlsx` workbook in memory with custom `<sheetData>` XML.
fn build_xlsx_with_sheet_xml(sheet_xml: &[u8], include_vba_macro: bool) -> Result<Vec<u8>, String> {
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
        w.write_all(sheet_xml).map_err(|e| e.to_string())?;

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

fn build_minimal_xlsx(include_vba_macro: bool) -> Result<Vec<u8>, String> {
    build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Account</t></is></c>
      <c r="B1"><v>12345.67</v></c>
    </row>
  </sheetData>
</worksheet>"#,
        include_vba_macro,
    )
}

#[test]
fn calamine_parses_exact_decimal_mantissa_blocks_sparse_oom_and_macros() -> Result<(), String> {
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

    // Major 11: Two decimal values beyond f64 53-bit precision that collide when rounded to f64
    // (`12345678901234567.01` vs `12345678901234567.02`) MUST stay distinct with exact kopecks!
    let high_prec_xlsx = build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1"><v>12345678901234567.01</v></c>
      <c r="B1"><v>12345678901234567.02</v></c>
    </row>
  </sheetData>
</worksheet>"#,
        false,
    )?;
    let hp_parsed = parse_calamine_bytes(&high_prec_xlsx, &CalamineParseOptions::default())
        .map_err(|e| e.to_string())?;
    assert_eq!(
        hp_parsed.sheets[0].rows[0].cells[0].value,
        CellValue::Decimal {
            decimal_str: "12345678901234567.01".to_owned(),
            minor_units_i64: Some(1_234_567_890_123_456_701),
        }
    );
    assert_eq!(
        hp_parsed.sheets[0].rows[0].cells[1].value,
        CellValue::Decimal {
            decimal_str: "12345678901234567.02".to_owned(),
            minor_units_i64: Some(1_234_567_890_123_456_702),
        }
    );
    assert_ne!(
        hp_parsed.sheets[0].rows[0].cells[0].value,
        hp_parsed.sheets[0].rows[0].cells[1].value
    );

    // Major 10: Sparse OOM bomb with only 2 populated cells at A1 and XFD1048576 (no <dimension>!)
    // MUST abort immediately with status 30 BEFORE allocating a rectangular range!
    let sparse_bomb = build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1"><v>1</v></c></row>
    <row r="1048576"><c r="XFD1048576"><v>2</v></c></row>
  </sheetData>
</worksheet>"#,
        false,
    )?;
    let sparse_err = parse_calamine_bytes(&sparse_bomb, &CalamineParseOptions::default())
        .err()
        .ok_or_else(|| "expected sparse OOM bomb rejection".to_owned())?;
    assert_eq!(
        sparse_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    let macro_xlsx = build_minimal_xlsx(true)?;
    let err = parse_calamine_bytes(&macro_xlsx, &CalamineParseOptions::default())
        .err()
        .ok_or_else(|| "expected macro binary rejection".to_owned())?;
    assert_eq!(
        err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    // Round 2 Major 8: Long fractional mantissa (> 28 digits) MUST NOT be silently rounded by
    // Decimal::from_str; exact original value must be preserved verbatim (and huge exponent rejected).
    let long_mantissa_xlsx = build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1"><v>0.123456789012345678901234567899</v></c>
      <c r="B1"><v>1.5e-30</v></c>
    </row>
  </sheetData>
</worksheet>"#,
        false,
    )?;
    let lm_parsed = parse_calamine_bytes(&long_mantissa_xlsx, &CalamineParseOptions::default())
        .map_err(|e| e.to_string())?;
    assert_eq!(
        lm_parsed.sheets[0].rows[0].cells[0].value,
        CellValue::Decimal {
            decimal_str: "0.123456789012345678901234567899".to_owned(),
            minor_units_i64: None,
        }
    );
    assert_eq!(
        lm_parsed.sheets[0].rows[0].cells[1].value,
        CellValue::Decimal {
            decimal_str: "0.0000000000000000000000000000015".to_owned(),
            minor_units_i64: None,
        }
    );
    let absurd_exp_xlsx = build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1"><v>1.5e-500</v></c></row>
  </sheetData>
</worksheet>"#,
        false,
    )?;
    let absurd_err = parse_calamine_bytes(&absurd_exp_xlsx, &CalamineParseOptions::default())
        .err()
        .ok_or_else(|| {
            "extreme scientific exponent must fail instead of rounding to 0".to_owned()
        })?;
    assert_eq!(
        absurd_err.ffi_status_code(),
        AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING
    );

    // Round 2 Major 7: Sparse `.xls` (OLE2 + BIFF8) with only 2 cells at (0,0) and (65535,255)
    // (16_777_216 rectangular cells, even with a falsified tiny DIMENSIONS record!) MUST abort
    // with status 30 BEFORE `calamine::worksheet_range` materializes a dense grid!
    let sparse_xls = build_synthetic_ole2_biff8_xls(65_535, 255);
    let xls_err = parse_calamine_bytes(&sparse_xls, &CalamineParseOptions::default())
        .err()
        .ok_or_else(|| {
            "sparse .xls OOM bomb must be rejected before dense allocation".to_owned()
        })?;
    assert_eq!(
        xls_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    Ok(())
}

/// Builds a minimal valid OLE2/CFB + BIFF8 `.xls` containing 1 worksheet with 2 RK cells at
/// `(0, 0)` and `(far_row, far_col)` and a tiny deceptive `DIMENSIONS` record (`1x1`).
fn build_synthetic_ole2_biff8_xls(far_row: u16, far_col: u16) -> Vec<u8> {
    fn push_rec(buf: &mut Vec<u8>, id: u16, payload: &[u8]) {
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        buf.extend_from_slice(payload);
    }

    // Build BIFF8 Workbook stream: Globals substream + Worksheet substream.
    let mut globals = Vec::new();
    // BOF (0x0809): version BIFF8 (0x0600), type WorkbookGlobals (0x0005)
    let bof_globals: [u8; 16] = [
        0x00, 0x06, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00,
        0x00,
    ];
    push_rec(&mut globals, 0x0809, &bof_globals);

    // Reserve BoundSheet8 (0x0085): 4-byte lbPlyPos + 2-byte flags + 1-byte len + 1-byte flags + "S1"
    let bs_offset_pos = globals.len() + 4;
    let bs_payload: [u8; 10] = [0, 0, 0, 0, 0x00, 0x00, 2, 0x00, b'S', b'1'];
    push_rec(&mut globals, 0x0085, &bs_payload);
    // EOF (0x000A)
    push_rec(&mut globals, 0x000A, &[]);

    let ws_offset = globals.len() as u32;
    globals[bs_offset_pos..bs_offset_pos + 4].copy_from_slice(&ws_offset.to_le_bytes());

    let mut biff = globals;
    // Worksheet BOF (0x0809): type Worksheet (0x0010)
    let bof_ws: [u8; 16] = [
        0x00, 0x06, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00,
        0x00,
    ];
    push_rec(&mut biff, 0x0809, &bof_ws);
    // Deceptive small DIMENSIONS (0x0200): rwMic=0, rwMac=1, colMic=0, colMac=1
    let mut dim = [0u8; 14];
    dim[4..8].copy_from_slice(&1u32.to_le_bytes());
    dim[10..12].copy_from_slice(&1u16.to_le_bytes());
    push_rec(&mut biff, 0x0200, &dim);
    // Cell 1: RK (0x027E) at (0, 0)
    let mut rk1 = [0u8; 10];
    rk1[6..10].copy_from_slice(&((1i32 << 2) | 0x02).to_le_bytes());
    push_rec(&mut biff, 0x027E, &rk1);
    // Cell 2: RK (0x027E) at (far_row, far_col)
    let mut rk2 = [0u8; 10];
    rk2[0..2].copy_from_slice(&far_row.to_le_bytes());
    rk2[2..4].copy_from_slice(&far_col.to_le_bytes());
    rk2[6..10].copy_from_slice(&((2i32 << 2) | 0x02).to_le_bytes());
    push_rec(&mut biff, 0x027E, &rk2);
    // EOF (0x000A)
    push_rec(&mut biff, 0x000A, &[]);

    // Pad Workbook stream to >= 4096 bytes so it uses regular FAT sectors (8 sectors of 512 bytes).
    let wb_len = biff.len().max(4096);
    biff.resize(wb_len, 0);
    let wb_sectors = wb_len.div_ceil(512);

    // Wrap in valid OLE2/CFB v3 (512-byte sectors):
    // Sector 0 = FAT, Sector 1 = Directory, Sectors 2..(2 + wb_sectors) = Workbook stream.
    let mut cfb = vec![0u8; (1 + 2 + wb_sectors) * 512];
    // Header
    cfb[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    cfb[24..26].copy_from_slice(&0x003Eu16.to_le_bytes()); // minor version
    cfb[26..28].copy_from_slice(&0x0003u16.to_le_bytes()); // major version 3
    cfb[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes()); // little-endian BOM
    cfb[30..32].copy_from_slice(&9u16.to_le_bytes()); // sector shift = 512
    cfb[32..34].copy_from_slice(&6u16.to_le_bytes()); // mini sector shift = 64
    cfb[44..48].copy_from_slice(&1u32.to_le_bytes()); // 1 FAT sector
    cfb[48..52].copy_from_slice(&1u32.to_le_bytes()); // first dir sector = 1
    cfb[56..60].copy_from_slice(&4096u32.to_le_bytes()); // mini stream cutoff
    cfb[60..64].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // no mini FAT
    cfb[68..72].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // no extra DIFAT
    // DIFAT[0] = sector 0, rest FREESECT
    cfb[76..80].copy_from_slice(&0u32.to_le_bytes());
    for i in 1..109 {
        cfb[76 + i * 4..80 + i * 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    }

    // Sector 0 (offset 512): FAT
    let fat_off = 512;
    for i in 0..128 {
        cfb[fat_off + i * 4..fat_off + i * 4 + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    }
    cfb[fat_off..fat_off + 4].copy_from_slice(&0xFFFF_FFFDu32.to_le_bytes()); // FATSECT
    cfb[fat_off + 4..fat_off + 8].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // dir ENDOFCHAIN
    for s in 0..wb_sectors {
        let sid = 2 + s;
        let next = if s + 1 < wb_sectors {
            (sid + 1) as u32
        } else {
            0xFFFF_FFFEu32
        };
        cfb[fat_off + sid * 4..fat_off + sid * 4 + 4].copy_from_slice(&next.to_le_bytes());
    }

    // Sector 1 (offset 1024): Directory (Entry 0 = Root Entry, Entry 1 = Workbook)
    let dir_off = 1024;
    let write_dir_name = |buf: &mut [u8], name: &str| {
        let utf16: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        for (i, u) in utf16.iter().enumerate() {
            buf[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        let byte_len = (utf16.len() * 2) as u16;
        buf[64..66].copy_from_slice(&byte_len.to_le_bytes());
    };
    write_dir_name(&mut cfb[dir_off..dir_off + 128], "Root Entry");
    cfb[dir_off + 66] = 5; // Root Storage
    cfb[dir_off + 67] = 1; // black
    cfb[dir_off + 68..dir_off + 72].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[dir_off + 72..dir_off + 76].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[dir_off + 76..dir_off + 80].copy_from_slice(&1u32.to_le_bytes()); // child = Entry 1
    cfb[dir_off + 116..dir_off + 120].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());

    let wb_dir_off = dir_off + 128;
    write_dir_name(&mut cfb[wb_dir_off..wb_dir_off + 128], "Workbook");
    cfb[wb_dir_off + 66] = 2; // Stream
    cfb[wb_dir_off + 67] = 1;
    cfb[wb_dir_off + 68..wb_dir_off + 72].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[wb_dir_off + 72..wb_dir_off + 76].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[wb_dir_off + 76..wb_dir_off + 80].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[wb_dir_off + 116..wb_dir_off + 120].copy_from_slice(&2u32.to_le_bytes()); // start sector = 2
    cfb[wb_dir_off + 120..wb_dir_off + 124].copy_from_slice(&(wb_len as u32).to_le_bytes());

    // Sectors 2..: Workbook stream
    cfb[1536..1536 + biff.len()].copy_from_slice(&biff);
    cfb
}
