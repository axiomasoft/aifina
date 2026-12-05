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

    // Major 9: Sub-64KiB high-ratio ZIP bomb (32 KiB zeros -> ~60 bytes) MUST be rejected with
    // status 30, AND an inflated caller policy (u64::MAX / usize::MAX / 999_999) MUST be clamped!
    let small_bomb = build_forged_zip_bomb(32 * 1024, 128)?;
    let inflated_policy = AfmigUnpackPolicy {
        max_unpacked_bytes: u64::MAX,
        max_compression_ratio: 999_999,
        max_entries: usize::MAX,
        require_manifest: false,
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
    Ok(())
}
