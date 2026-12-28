//! End-to-end integration tests for `aifina-xml-xsd` (P1.3 §4.1):
//! - Anti-Zip-bomb guard (150 MiB bomb with forged 1 KiB header, `../../evil.xml`, symlink)
//! - XXE / `<!DOCTYPE` / `<!ENTITY` / external `schemaLocation` & `xs:import` rejection
//! - Offline XSD validation of `windows-1251` УПД 5.03 (with line 5б) and НДС 5.12 + GNIVC errors
//! - `1CClientBankExchange 1.03` autodetect across `windows-1251`, `CP866`, and `UTF-8`
//! - `.afmig` streaming unpacker (SHA-256/BLAKE3 + `EnterpriseData 1.16`) & `calamine` `.xlsx`

#[path = "xsd_zipbomb_and_1c_test/afmig.rs"]
mod afmig;
#[path = "xsd_zipbomb_and_1c_test/spreadsheet.rs"]
mod spreadsheet;

use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use encoding_rs::{IBM866, WINDOWS_1251};
use sha2::{Digest, Sha256};
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

use aifina_ports::XsdValidator;
use aifina_xml_xsd::{
    AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID, AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
    AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL, AfmigUnpackPolicy, CalamineParseOptions, CellValue,
    DetectedEncoding, Libxml2XsdValidator, XmlXsdError, ZipGuardPolicy, decode_client_bank_1c,
    decode_fns_xml, decode_xml_1c_lenient, inspect_enterprise_data_xml, inspect_zip_archive,
    parse_calamine_bytes, parse_client_bank_1c, transcode_cp1251_xml, unpack_afmig_bytes,
    unpack_afmig_file_to_staging_dir, unpack_afmig_to_staging_dir,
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
fn libxml2_precheck_rejects_xxe_doctype_entity_utf16_and_embedded_nul() -> Result<(), String> {
    let simple_xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="Root" type="xs:string"/>
</xs:schema>"#;

    // 1. XXE DOCTYPE / ENTITY rejected pre-FFI with aifina.parser.doctype_forbidden
    let xxe_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<Root>&xxe;</Root>"#;
    let err = Libxml2XsdValidator::validate_with_xsd_bytes(xxe_xml, simple_xsd, "TEST")
        .err()
        .ok_or_else(|| "expected XXE DOCTYPE rejection".to_owned())?;
    assert_eq!(err.code, "aifina.parser.doctype_forbidden");

    // 2. Embedded NUL byte (libxml2 #1213 regression) rejected fail-closed pre-FFI
    let nul_xml = b"<?xml version=\"1.0\"?><Root>abc\0def</Root>";
    let nul_err = Libxml2XsdValidator::validate_with_xsd_bytes(nul_xml, simple_xsd, "TEST")
        .err()
        .ok_or_else(|| "expected NUL byte rejection".to_owned())?;
    assert_eq!(nul_err.code, "aifina.parser.doctype_forbidden");

    // 3. UTF-16 LE BOM rejected pre-FFI (prevents ASCII DOCTYPE scanner bypass)
    let utf16_bom = b"\xFF\xFE<\x00R\x00o\x00o\x00t\x00/\x00>\x00";
    let utf16_err = Libxml2XsdValidator::validate_with_xsd_bytes(utf16_bom, simple_xsd, "TEST")
        .err()
        .ok_or_else(|| "expected UTF-16 BOM rejection".to_owned())?;
    assert_eq!(utf16_err.code, "aifina.parser.doctype_forbidden");

    // 4. CVE-like deeply nested XML (> 256 levels) rejected cleanly without crash (#1097)
    let mut deep = String::from("<?xml version=\"1.0\"?>");
    for _ in 0..300 {
        deep.push_str("<A>");
    }
    for _ in 0..300 {
        deep.push_str("</A>");
    }
    let deep_res =
        Libxml2XsdValidator::validate_with_xsd_bytes(deep.as_bytes(), simple_xsd, "DEEP");
    assert!(deep_res.is_err() || matches!(deep_res, Ok(ref r) if !r.valid));
    Ok(())
}

#[test]
fn libxml2_validates_win1251_transcoded_xml_and_catches_xsd_violations() -> Result<(), String> {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:simpleType name="InnType">
    <xs:restriction base="xs:string">
      <xs:pattern value="[0-9]{10}"/>
    </xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="AmountType">
    <xs:restriction base="xs:decimal">
      <xs:totalDigits value="10"/>
      <xs:fractionDigits value="2"/>
      <xs:minInclusive value="0.00"/>
    </xs:restriction>
  </xs:simpleType>
  <xs:element name="Файл">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="СвПрод">
          <xs:complexType>
            <xs:attribute name="ИННЮЛ" type="InnType" use="required"/>
            <xs:attribute name="Наим" type="xs:string" use="required"/>
          </xs:complexType>
        </xs:element>
        <xs:element name="Сумма" type="AmountType"/>
      </xs:sequence>
      <xs:attribute name="ВерсФорм" use="required">
        <xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:enumeration value="5.03"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:attribute>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
        .as_bytes();

    let mut validator = Libxml2XsdValidator::new();
    validator.register_schema("UPD_503", xsd.to_vec());

    // 1. Valid windows-1251 XML is transcoded and passes XSD validation.
    let upd_utf8 = r#"<?xml version="1.0" encoding="windows-1251"?>
<Файл ВерсФорм="5.03">
  <СвПрод ИННЮЛ="7707083893" Наим="ООО Ромашка"/>
  <Сумма>30500.00</Сумма>
</Файл>"#;
    let (upd_win1251, _, unmapped) = WINDOWS_1251.encode(upd_utf8);
    assert!(!unmapped);

    // Raw bytes preserved verbatim for GOST verification.
    let decoded = decode_fns_xml(&upd_win1251).map_err(|e| e.to_string())?;
    assert_eq!(decoded.encoding, DetectedEncoding::Windows1251);
    assert_eq!(decoded.raw_bytes, upd_win1251.as_ref());

    // Deterministic CP1251 transcoder rewrites declaration to UTF-8.
    let transcoded = transcode_cp1251_xml(&upd_win1251);
    assert!(std::str::from_utf8(&transcoded).is_ok_and(|s| s.contains("encoding=\"UTF-8\"")));

    let ok_rep = validator
        .validate(&upd_win1251, "UPD_503")
        .map_err(|e| e.detail)?;
    assert!(ok_rep.valid, "violations: {:?}", ok_rep.violations);
    #[cfg(aifina_vendored_libxml2)]
    assert_eq!(ok_rep.engine, "libxml2-2.15.4-patched");
    #[cfg(not(aifina_vendored_libxml2))]
    assert_eq!(ok_rep.engine, "libxml2-system");

    // 2. Invalid INN pattern -> valid == false with libxml2 violation
    let bad_inn_utf8 = upd_utf8.replace("7707083893", "BAD_INN");
    let (bad_inn_win, _, _) = WINDOWS_1251.encode(&bad_inn_utf8);
    let bad_inn_rep = validator
        .validate(&bad_inn_win, "UPD_503")
        .map_err(|e| e.detail)?;
    assert!(!bad_inn_rep.valid);
    assert!(!bad_inn_rep.violations.is_empty());

    // 3. FractionDigits violation (3 fractional digits `30500.123`) -> valid == false
    let bad_amt_utf8 = upd_utf8.replace("30500.00", "30500.123");
    let (bad_amt_win, _, _) = WINDOWS_1251.encode(&bad_amt_utf8);
    let bad_amt_rep = validator
        .validate(&bad_amt_win, "UPD_503")
        .map_err(|e| e.detail)?;
    assert!(!bad_amt_rep.valid);

    // 4. Unknown schema_id -> 404 ProblemDetails
    let missing_err = validator
        .validate(&upd_win1251, "NO_SUCH_SCHEMA")
        .err()
        .ok_or_else(|| "unknown schema_id must fail".to_owned())?;
    assert_eq!(missing_err.status, 404);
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
fn libxml2_enforces_xs_choice_sequence_and_max_occurs() -> Result<(), String> {
    let xsd = br#"<?xml version="1.0" encoding="UTF-8"?>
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

    let ok = Libxml2XsdValidator::validate_with_xsd_bytes(
        br#"<?xml version="1.0" encoding="UTF-8"?><Order><Head/><Org/><Tail/></Order>"#,
        xsd,
        "CHOICE",
    )
    .map_err(|e| e.detail)?;
    assert!(ok.valid);

    for bad in [
        br#"<?xml version="1.0" encoding="UTF-8"?><Order><Head/><Tail/></Order>"#.as_slice(),
        br#"<?xml version="1.0" encoding="UTF-8"?><Order><Head/><Org/><Person/><Tail/></Order>"#
            .as_slice(),
        br#"<?xml version="1.0" encoding="UTF-8"?><Order><Head/><Tail/><Org/></Order>"#.as_slice(),
        br#"<?xml version="1.0" encoding="UTF-8"?><Order><Org/><Tail/></Order>"#.as_slice(),
    ] {
        let rep = Libxml2XsdValidator::validate_with_xsd_bytes(bad, xsd, "CHOICE")
            .map_err(|e| e.detail)?;
        assert!(
            !rep.valid,
            "expected invalid XML under xs:choice/xs:sequence"
        );
    }
    Ok(())
}
