//! Deterministic 14-line `windows-1251` -> `UTF-8` XML transcoder (`v2/06 §3.1`) preserving
//! byte offset 0 of the root element and exact XSD line/column coordinates.

use encoding_rs::WINDOWS_1251;

/// Transcodes a `windows-1251` XML buffer into UTF-8 while replacing `windows-1251"` (or `'`)
/// in the XML prolog with exact 13-byte `UTF-8"       ` (7 spaces) so byte offsets are preserved.
#[must_use]
pub fn transcode_cp1251_xml(raw: &[u8]) -> Vec<u8> {
    let (decoded, _, _) = WINDOWS_1251.decode(raw);
    let mut s = decoded.into_owned();
    let head_len = s.floor_char_boundary(s.len().min(256));
    if let Some(pos) = s[..head_len].to_ascii_lowercase().find("windows-1251") {
        let quote = s.as_bytes().get(pos + 12).copied().unwrap_or(b'"');
        if quote == b'"' || quote == b'\'' {
            let replacement = format!("UTF-8{}       ", char::from(quote));
            s.replace_range(pos..pos + 13, &replacement);
        }
    }
    s.into_bytes()
}
