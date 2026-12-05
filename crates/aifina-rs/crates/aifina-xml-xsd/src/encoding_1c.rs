//! Deterministic byte-level encoding autodetector and transcoder (`UTF-8`, `UTF-8 BOM`,
//! `windows-1251`, `IBM866`) for `1CClientBankExchange 1.03` and FNS XML documents.
//!
//! Always preserves the original raw byte slice untouched so detached GOST UKEP signatures can
//! be verified over the exact original `windows-1251` bytes without re-encoding drift.

use std::collections::BTreeMap;
use std::str::FromStr;

use encoding_rs::{IBM866, UTF_8, WINDOWS_1251};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::XmlXsdError;

/// UTF-8 Byte Order Mark (`EF BB BF`).
const UTF8_BOM: &[u8; 3] = &[0xEF, 0xBB, 0xBF];

/// Detected character encoding of an input byte stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DetectedEncoding {
    /// UTF-8 without BOM.
    Utf8,
    /// UTF-8 with leading BOM (`EF BB BF`).
    Utf8Bom,
    /// Microsoft Windows-1251 (`CP1251`).
    Windows1251,
    /// IBM866 (`CP866` / DOS Cyrillic).
    Ibm866,
}

impl DetectedEncoding {
    /// Canonical human-readable IANA/1C label for diagnostics and JCS reports.
    #[must_use]
    pub const fn as_label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8-BOM",
            Self::Windows1251 => "windows-1251",
            Self::Ibm866 => "IBM866",
        }
    }
}

/// Decoded UTF-8 text paired with the immutable raw original bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedText<'a> {
    /// Untouched raw bytes for GOST UKEP signature verification or digest calculation.
    pub raw_bytes: &'a [u8],
    /// Detected source encoding.
    pub encoding: DetectedEncoding,
    /// Decoded UTF-8 text.
    pub decoded_utf8: String,
    /// Number of invalid XML 1.0 control bytes stripped (only non-zero in lenient 1C XML mode).
    pub sanitized_control_bytes: usize,
}

/// Parsed document section from `1CClientBankExchange 1.03`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientBankDocument {
    /// Value of `СекцияДокумент=...` (e.g. `Платежное поручение`).
    pub doc_type: String,
    /// Document number (`Номер`), if present.
    pub number: Option<String>,
    /// Document date (`Дата`), if present.
    pub date: Option<String>,
    /// Exact monetary amount in minor units (kopecks, `i64`), parsed via `Decimal`.
    pub amount_minor: Option<i64>,
    /// Ordered key-value fields inside the section.
    pub fields: BTreeMap<String, String>,
}

/// Structured representation of a `1CClientBankExchange 1.03` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientBankExchangeDoc {
    /// Detected byte encoding of the original file.
    pub encoding: DetectedEncoding,
    /// Format version (`ВерсияФормата`, e.g. `1.03`).
    pub format_version: Option<String>,
    /// Declared encoding header (`Кодировка`), if present.
    pub declared_encoding: Option<String>,
    /// Sender (`Отправитель`).
    pub sender: Option<String>,
    /// Receiver (`Получатель`).
    pub receiver: Option<String>,
    /// Header key-value map prior to sections.
    pub header_fields: BTreeMap<String, String>,
    /// Parsed payment documents.
    pub documents: Vec<ClientBankDocument>,
}

/// Checks if raw bytes contain a `Кодировка=` directive in UTF-8, Windows-1251, or IBM866.
fn detect_client_bank_directive(raw: &[u8]) -> Option<DetectedEncoding> {
    // Only scan the first 4 KiB header region.
    let head = &raw[..raw.len().min(4096)];

    // "Кодировка=" encoded in UTF-8, windows-1251, and IBM866.
    const KEY_UTF8: &[u8] = "Кодировка=".as_bytes();
    const KEY_WIN1251: &[u8] = &[0xCA, 0xEE, 0xE4, 0xE8, 0xF0, 0xEE, 0xE2, 0xEA, 0xE0, b'='];
    const KEY_CP866: &[u8] = &[0x8A, 0xAE, 0xA4, 0xA8, 0xE0, 0xAE, 0xA2, 0xAA, 0xA0, b'='];

    let patterns: [(&[u8], DetectedEncoding); 3] = [
        (KEY_UTF8, DetectedEncoding::Utf8),
        (KEY_WIN1251, DetectedEncoding::Windows1251),
        (KEY_CP866, DetectedEncoding::Ibm866),
    ];

    for (key_bytes, key_enc) in patterns {
        if let Some(pos) = find_subslice(head, key_bytes) {
            let val_start = pos + key_bytes.len();
            let val_end = head[val_start..]
                .iter()
                .position(|&b| b == b'\r' || b == b'\n')
                .map_or(head.len(), |off| val_start + off);
            let val_slice = &head[val_start..val_end];
            let val_ascii = String::from_utf8_lossy(val_slice)
                .trim()
                .to_ascii_lowercase();
            if val_ascii.contains("windows") || val_ascii.contains("1251") {
                return Some(DetectedEncoding::Windows1251);
            }
            if val_ascii.contains("dos") || val_ascii.contains("866") {
                return Some(DetectedEncoding::Ibm866);
            }
            if val_ascii.contains("utf-8") || val_ascii.contains("utf8") {
                return Some(if raw.starts_with(UTF8_BOM) {
                    DetectedEncoding::Utf8Bom
                } else {
                    DetectedEncoding::Utf8
                });
            }
            // Value not recognized, fall back to the encoding that matched the key itself.
            return Some(key_enc);
        }
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Deterministic Cyrillic byte-pair scorer separating `windows-1251` from `IBM866` on
/// non-UTF-8 inputs.
fn score_cyrillic_single_byte(raw: &[u8]) -> DetectedEncoding {
    let mut win1251_score: i64 = 0;
    let mut cp866_score: i64 = 0;

    let sample = &raw[..raw.len().min(64 * 1024)];

    for &b in sample {
        if b < 0x80 {
            continue;
        }
        // Windows-1251 Cyrillic letters: 0xC0..=0xFF, Ё=0xA8, ё=0xB8.
        if (0xC0..=0xFF).contains(&b) {
            win1251_score += 3;
        } else if b == 0xA8 || b == 0xB8 {
            win1251_score += 1;
        } else if (0x80..=0xBF).contains(&b) {
            // Non-letter symbols/controls in win1251, whereas 0x80..=0xAF are Cyrillic in CP866!
            win1251_score -= 2;
        }

        // IBM866 Cyrillic letters: А..Я=0x80..=0x9F, а..п=0xA0..=0xAF, р..я=0xE0..=0xEF, Ё=0xF0, ё=0xF1.
        if (0x80..=0xAF).contains(&b) || (0xE0..=0xEF).contains(&b) {
            cp866_score += 3;
        } else if b == 0xF0 || b == 0xF1 {
            cp866_score += 1;
        } else if (0xB0..=0xDF).contains(&b) {
            // Box-drawing characters in IBM866, whereas 0xC0..=0xDF are uppercase Cyrillic in win1251!
            cp866_score -= 4;
        } else if b >= 0xF2 {
            // Math/special symbols in IBM866, whereas 0xF2..=0xFF are very common lowercase т..я in win1251!
            cp866_score -= 4;
        }
    }

    // Bonus for consecutive lowercase Cyrillic pairs in each encoding.
    for pair in sample.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let win_low_a = (0xE0..=0xFF).contains(&a);
        let win_low_b = (0xE0..=0xFF).contains(&b);
        if win_low_a && win_low_b {
            win1251_score += 2;
        }
        let dos_low_a = (0xA0..=0xAF).contains(&a) || (0xE0..=0xEF).contains(&a);
        let dos_low_b = (0xA0..=0xAF).contains(&b) || (0xE0..=0xEF).contains(&b);
        if dos_low_a && dos_low_b {
            cp866_score += 2;
        }
    }

    if cp866_score > win1251_score {
        DetectedEncoding::Ibm866
    } else {
        DetectedEncoding::Windows1251
    }
}

/// Decodes a `1CClientBankExchange 1.03` payload using BOM, `Кодировка=` directive, and
/// deterministic Cyrillic byte heuristics, preserving `raw` verbatim.
pub fn decode_client_bank_1c(raw: &[u8]) -> Result<DecodedText<'_>, XmlXsdError> {
    if raw.is_empty() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "empty 1CClientBankExchange input".to_owned(),
        ));
    }

    let encoding = if raw.starts_with(UTF8_BOM) {
        DetectedEncoding::Utf8Bom
    } else if let Some(dir_enc) = detect_client_bank_directive(raw) {
        dir_enc
    } else if std::str::from_utf8(raw).is_ok() {
        DetectedEncoding::Utf8
    } else {
        score_cyrillic_single_byte(raw)
    };

    let decoded_utf8 = decode_with_encoding(raw, encoding)?;
    Ok(DecodedText {
        raw_bytes: raw,
        encoding,
        decoded_utf8,
        sanitized_control_bytes: 0,
    })
}

/// Parses a `1CClientBankExchange 1.03` text file into structured header and document sections.
pub fn parse_client_bank_1c(raw: &[u8]) -> Result<ClientBankExchangeDoc, XmlXsdError> {
    let decoded = decode_client_bank_1c(raw)?;
    let mut header_fields = BTreeMap::new();
    let mut documents = Vec::new();
    let mut current_doc: Option<ClientBankDocument> = None;
    let mut in_account_section = false;
    let mut saw_magic = false;

    for raw_line in decoded.decoded_utf8.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "1CClientBankExchange" {
            saw_magic = true;
            continue;
        }
        if line == "КонецФайла" {
            break;
        }
        if line == "СекцияРасчСчет" {
            in_account_section = true;
            continue;
        }
        if line == "КонецРасчСчет" {
            in_account_section = false;
            continue;
        }
        if line == "КонецДокумента" {
            if let Some(doc) = current_doc.take() {
                documents.push(doc);
            }
            continue;
        }

        if let Some((key, value)) = line.split_once('=') {
            let k = key.trim();
            let v = value.trim();
            if k == "СекцияДокумент" {
                if let Some(prev) = current_doc.take() {
                    documents.push(prev);
                }
                current_doc = Some(ClientBankDocument {
                    doc_type: v.to_owned(),
                    number: None,
                    date: None,
                    amount_minor: None,
                    fields: BTreeMap::new(),
                });
                continue;
            }

            if let Some(doc) = current_doc.as_mut() {
                match k {
                    "Номер" => doc.number = Some(v.to_owned()),
                    "Дата" => doc.date = Some(v.to_owned()),
                    "Сумма" => {
                        doc.amount_minor = Some(parse_decimal_to_minor_i64(v)?);
                    }
                    _ => {}
                }
                doc.fields.insert(k.to_owned(), v.to_owned());
            } else if !in_account_section {
                header_fields.insert(k.to_owned(), v.to_owned());
            }
        }
    }

    if !saw_magic {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "missing '1CClientBankExchange' header line".to_owned(),
        ));
    }

    if let Some(doc) = current_doc.take() {
        documents.push(doc);
    }

    Ok(ClientBankExchangeDoc {
        encoding: decoded.encoding,
        format_version: header_fields.get("ВерсияФормата").cloned(),
        declared_encoding: header_fields.get("Кодировка").cloned(),
        sender: header_fields.get("Отправитель").cloned(),
        receiver: header_fields.get("Получатель").cloned(),
        header_fields,
        documents,
    })
}

/// Parses an exact decimal string (e.g. `"12345.67"` or `"12345,67"`) into signed `i64` minor units
/// using `rust_decimal` (zero floating-point arithmetic).
pub fn parse_decimal_to_minor_i64(raw: &str) -> Result<i64, XmlXsdError> {
    let normalized = raw.trim().replace(',', ".");
    let dec = Decimal::from_str(&normalized).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid decimal amount '{raw}': {err}"))
    })?;
    let scaled = dec
        .checked_mul(Decimal::from(100))
        .ok_or_else(|| XmlXsdError::XmlMalformedOrEncoding(format!("amount overflow: '{raw}'")))?;
    if !scaled.fract().is_zero() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "amount '{raw}' has more than 2 fractional digits"
        )));
    }
    i64::try_from(scaled).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("amount '{raw}' out of i64 range: {err}"))
    })
}

/// Extracts the declared `encoding="..."` attribute from an XML declaration prefix, if present.
fn extract_xml_declared_encoding(raw: &[u8]) -> Option<String> {
    let slice = if raw.starts_with(UTF8_BOM) {
        &raw[UTF8_BOM.len()..]
    } else {
        raw
    };
    let head = &slice[..slice.len().min(512)];
    let trimmed_start = head
        .iter()
        .position(|&b| !b.is_ascii_whitespace())
        .unwrap_or(0);
    let head = &head[trimmed_start..];
    if !head.starts_with(b"<?xml") {
        return None;
    }
    let decl_end = find_subslice(head, b"?>")?;
    let decl_ascii = String::from_utf8_lossy(&head[..decl_end]);
    let lower = decl_ascii.to_ascii_lowercase();
    let enc_idx = lower.find("encoding")?;
    let after_key = &decl_ascii[enc_idx + "encoding".len()..];
    let after_eq = after_key.trim_start().strip_prefix('=')?.trim_start();
    let quote = after_eq.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &after_eq[1..];
    let end_q = rest.find(quote)?;
    Some(rest[..end_q].trim().to_owned())
}

/// Strict XML byte decoder for FNS/SFR statutory XML (`UTF-8`, `UTF-8 BOM`, `windows-1251`,
/// `IBM866`). Preserves the raw original byte slice for GOST UKEP signature checks.
pub fn decode_fns_xml(raw: &[u8]) -> Result<DecodedText<'_>, XmlXsdError> {
    if raw.is_empty() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "empty XML payload".to_owned(),
        ));
    }

    let declared = extract_xml_declared_encoding(raw).map(|s| s.to_ascii_lowercase());
    let encoding = match declared.as_deref() {
        Some("windows-1251" | "cp1251" | "win-1251") => DetectedEncoding::Windows1251,
        Some("ibm866" | "cp866" | "866") => DetectedEncoding::Ibm866,
        Some("utf-8" | "utf8") => {
            if raw.starts_with(UTF8_BOM) {
                DetectedEncoding::Utf8Bom
            } else {
                DetectedEncoding::Utf8
            }
        }
        Some(other) => {
            return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                "unsupported XML encoding declaration '{other}'"
            )));
        }
        None => {
            if raw.starts_with(UTF8_BOM) {
                DetectedEncoding::Utf8Bom
            } else if std::str::from_utf8(raw).is_ok() {
                DetectedEncoding::Utf8
            } else {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "XML without encoding declaration is not valid UTF-8".to_owned(),
                ));
            }
        }
    };

    let decoded_utf8 = decode_with_encoding(raw, encoding)?;
    Ok(DecodedText {
        raw_bytes: raw,
        encoding,
        decoded_utf8,
        sanitized_control_bytes: 0,
    })
}

/// Lenient XML byte decoder for 1C migration streams (`ADR-055`): detects deceptive
/// `encoding="UTF-8"` declarations containing raw `windows-1251` bytes and strips illegal XML 1.0
/// control bytes (`0x00..=0x08`, `0x0B`, `0x0C`, `0x0E..=0x1F`).
pub fn decode_xml_1c_lenient(raw: &[u8]) -> Result<DecodedText<'_>, XmlXsdError> {
    if raw.is_empty() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "empty 1C XML payload".to_owned(),
        ));
    }

    let declared = extract_xml_declared_encoding(raw).map(|s| s.to_ascii_lowercase());
    let encoding = match declared.as_deref() {
        Some("windows-1251" | "cp1251" | "win-1251") => DetectedEncoding::Windows1251,
        Some("ibm866" | "cp866" | "866") => DetectedEncoding::Ibm866,
        Some("utf-8" | "utf8") => {
            if raw.starts_with(UTF8_BOM) && std::str::from_utf8(&raw[3..]).is_ok() {
                DetectedEncoding::Utf8Bom
            } else if std::str::from_utf8(raw).is_ok() {
                DetectedEncoding::Utf8
            } else {
                // Deceptive UTF-8 header wrapping raw CP1251/CP866 bytes (ADR-055).
                score_cyrillic_single_byte(raw)
            }
        }
        Some(other) => {
            return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                "unsupported 1C XML encoding '{other}'"
            )));
        }
        None => {
            if raw.starts_with(UTF8_BOM) && std::str::from_utf8(&raw[3..]).is_ok() {
                DetectedEncoding::Utf8Bom
            } else if std::str::from_utf8(raw).is_ok() {
                DetectedEncoding::Utf8
            } else {
                score_cyrillic_single_byte(raw)
            }
        }
    };

    let decoded = decode_with_encoding(raw, encoding)?;
    let mut sanitized = String::with_capacity(decoded.len());
    let mut stripped = 0usize;
    for ch in decoded.chars() {
        let code = ch as u32;
        let illegal_xml10_ctrl =
            (code <= 0x08) || code == 0x0B || code == 0x0C || (0x0E..=0x1F).contains(&code);
        if illegal_xml10_ctrl {
            stripped += 1;
        } else {
            sanitized.push(ch);
        }
    }

    Ok(DecodedText {
        raw_bytes: raw,
        encoding,
        decoded_utf8: sanitized,
        sanitized_control_bytes: stripped,
    })
}

fn decode_with_encoding(raw: &[u8], encoding: DetectedEncoding) -> Result<String, XmlXsdError> {
    match encoding {
        DetectedEncoding::Utf8 => std::str::from_utf8(raw).map(str::to_owned).map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!("invalid UTF-8 byte sequence: {err}"))
        }),
        DetectedEncoding::Utf8Bom => {
            let body = raw.strip_prefix(UTF8_BOM).unwrap_or(raw);
            let (cow, had_errors) = UTF_8.decode_without_bom_handling(body);
            if had_errors {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "invalid UTF-8 byte sequence after BOM".to_owned(),
                ));
            }
            Ok(cow.into_owned())
        }
        DetectedEncoding::Windows1251 => {
            let (cow, had_errors) = WINDOWS_1251.decode_without_bom_handling(raw);
            if had_errors {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "invalid windows-1251 byte sequence".to_owned(),
                ));
            }
            Ok(cow.into_owned())
        }
        DetectedEncoding::Ibm866 => {
            let (cow, had_errors) = IBM866.decode_without_bom_handling(raw);
            if had_errors {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "invalid IBM866 byte sequence".to_owned(),
                ));
            }
            Ok(cow.into_owned())
        }
    }
}
