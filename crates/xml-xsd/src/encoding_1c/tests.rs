use super::*;

#[test]
fn client_bank_encoding_distinguishes_stale_directive_and_mismatches()
-> Result<(), Box<dyn std::error::Error>> {
    let base =
        "1CClientBankExchange\r\nКодировка=Windows\r\nПлательщик=ООО Альфа\r\nКонецФайла\r\n";

    let stale_utf8 = decode_client_bank_1c(base.as_bytes())?;
    assert_eq!(stale_utf8.encoding, DetectedEncoding::Utf8);
    assert!(stale_utf8.decoded_utf8.contains("ООО Альфа"));

    let mut bom = UTF8_BOM.to_vec();
    bom.extend_from_slice(base.as_bytes());
    let bom_ok = decode_client_bank_1c(&bom)?;
    assert_eq!(bom_ok.encoding, DetectedEncoding::Utf8Bom);
    assert!(bom_ok.decoded_utf8.starts_with("1CClientBankExchange"));

    let (cp1251, _, _) = WINDOWS_1251.encode(base);
    assert_eq!(
        decode_client_bank_1c(&cp1251)?.encoding,
        DetectedEncoding::Windows1251
    );

    let dos_text = base.replace("Кодировка=Windows", "Кодировка=DOS");
    let (dos, _, _) = IBM866.encode(&dos_text);
    assert_eq!(
        decode_client_bank_1c(&dos)?.encoding,
        DetectedEncoding::Ibm866
    );

    // Invalid bytes / declared-byte mismatches
    let mut bad_bom = UTF8_BOM.to_vec();
    bad_bom.extend_from_slice(&cp1251);
    let declared_utf8_src = base.replace("Кодировка=Windows", "Кодировка=UTF-8");
    let (declared_utf8_cp1251_bytes, _, _) = WINDOWS_1251.encode(&declared_utf8_src);
    let spaced_utf8_src = base.replace("Кодировка=Windows", "Кодировка =UTF-8");
    let (spaced_utf8_cp1251_bytes, _, _) = WINDOWS_1251.encode(&spaced_utf8_src);
    let utf8_key_bad_body = b"1CClientBankExchange\n\xD0\x9A\xD0\xBE\xD0\xB4\xD0\xB8\xD1\x80\xD0\xBE\xD0\xB2\xD0\xBA\xD0\xB0=UTF-8\n\xFF\n";
    let utf8_windows_dir_invalid_body =
            b"1CClientBankExchange\n\xD0\x9A\xD0\xBE\xD0\xB4\xD0\xB8\xD1\x80\xD0\xBE\xD0\xB2\xD0\xBA\xD0\xB0=Windows\n\xFF\n";
    for bad in [
        b"".as_slice(),
        &bad_bom,
        declared_utf8_cp1251_bytes.as_ref(),
        spaced_utf8_cp1251_bytes.as_ref(),
        utf8_key_bad_body.as_slice(),
        utf8_windows_dir_invalid_body.as_slice(),
    ] {
        assert!(matches!(
            decode_client_bank_1c(bad),
            Err(XmlXsdError::XmlMalformedOrEncoding(_))
        ));
    }
    Ok(())
}
